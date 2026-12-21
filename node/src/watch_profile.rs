use std::{collections::BTreeMap, path::Path, str::FromStr};

use bitcoin::{Address, Network as BitcoinNetwork, bip32::Xpub};
use miniscript::{Descriptor, DescriptorPublicKey};
use primitives::network::Network;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

const GAP_LIMIT: u32 = 20;
const MAX_DESCRIPTOR_INDEX: u32 = 100_000;

type WatchError = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Debug)]
pub struct WatchRequest {
    pub label: String,
    pub source: String,
    pub start_height: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WatchEntry {
    label: String,
    source: String,
    start_height: u32,
    descriptor: bool,
    #[serde(default)]
    limits: Vec<u32>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct WatchProfile {
    entries: Vec<WatchEntry>,
}

pub struct WatchScripts {
    pub scripts: Vec<Vec<u8>>,
    // A script can belong to more than one descriptor branch.
    positions: BTreeMap<Vec<u8>, Vec<(usize, usize, u32)>>,
}

impl WatchProfile {
    pub fn load(path: &Path, network: Network) -> Result<Self, WatchError> {
        let connection = Self::connection(path)?;
        let profile: Option<String> = connection
            .query_row(
                "SELECT profile FROM watch_profiles WHERE network = ?1",
                params![network.genesis_hash()],
                |row| row.get(0),
            )
            .optional()?;
        profile.map_or_else(
            || Ok(Self::default()),
            |json| Ok(serde_json::from_str(&json)?),
        )
    }

    pub fn save(&self, path: &Path, network: Network) -> Result<(), WatchError> {
        Self::connection(path)?.execute(
            "INSERT INTO watch_profiles (network, profile) VALUES (?1, ?2)
             ON CONFLICT(network) DO UPDATE SET profile = excluded.profile",
            params![network.genesis_hash(), serde_json::to_string(self)?],
        )?;
        Ok(())
    }

    fn connection(path: &Path) -> rusqlite::Result<Connection> {
        let connection = Connection::open(path)?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS watch_profiles (
                network BLOB PRIMARY KEY,
                profile TEXT NOT NULL
            )",
        )?;
        Ok(connection)
    }

    pub fn start_height(&self) -> Option<u32> {
        self.entries.iter().map(|entry| entry.start_height).min()
    }

    pub fn labels(&self, language: crate::language::Language) -> Vec<String> {
        self.entries
            .iter()
            .map(|entry| {
                if !entry.label.is_empty() {
                    entry.label.clone()
                } else if entry.descriptor {
                    format!(
                        "{} {}",
                        language.text("Descriptor", "Descripteur"),
                        entry.source.split('(').next().unwrap_or_default()
                    )
                } else {
                    entry.source.clone()
                }
            })
            .collect()
    }

    pub fn add(&mut self, request: WatchRequest, network: Network) -> Result<bool, WatchError> {
        let source = request.source.trim();
        if request.start_height == Some(0) || source.is_empty() || source.len() > 4096 {
            return Err(
                "give an address or public descriptor and a starting height of at least 1".into(),
            );
        }
        let source = address_from_uri(source)?;
        let source = unwrap_address_descriptor(source)?;
        let (source, descriptor, limits) = if source.contains('(') {
            let descriptor = parse_descriptor(source, network)?;
            let limits = descriptor
                .clone()
                .into_single_descriptors()?
                .iter()
                .map(|branch| if branch.has_wildcard() { GAP_LIMIT } else { 1 })
                .collect();
            (descriptor.to_string(), true, limits)
        } else if let Some(descriptor) = xpub_descriptor(source)? {
            let descriptor = parse_descriptor(&descriptor, network)?;
            (descriptor.to_string(), true, vec![GAP_LIMIT; 2])
        } else {
            let address = Address::from_str(source)
                .map_err(|_| "invalid Bitcoin address or unsupported public watch source")?
                .require_network(bitcoin_network(network))?;
            (address.to_string(), false, Vec::new())
        };

        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.source == source) {
            let old = (entry.start_height, entry.label.clone());
            if let Some(height) = request.start_height {
                entry.start_height = entry.start_height.min(height);
            }
            if !request.label.trim().is_empty() {
                entry.label = request.label.trim().to_owned();
            }
            return Ok(old != (entry.start_height, entry.label.clone()));
        }
        self.entries.push(WatchEntry {
            label: request.label.trim().to_owned(),
            source,
            start_height: request.start_height.unwrap_or(1),
            descriptor,
            limits,
        });
        Ok(true)
    }

    pub fn scripts(&self, network: Network) -> Result<WatchScripts, WatchError> {
        let mut positions = BTreeMap::<_, Vec<_>>::new();
        for (entry_index, entry) in self.entries.iter().enumerate() {
            if entry.descriptor {
                let branches =
                    parse_descriptor(&entry.source, network)?.into_single_descriptors()?;
                if branches.len() != entry.limits.len() {
                    return Err("invalid discovery state for descriptor".into());
                }
                for (branch_index, (branch, &limit)) in
                    branches.iter().zip(&entry.limits).enumerate()
                {
                    let allowed = if branch.has_wildcard() {
                        MAX_DESCRIPTOR_INDEX
                    } else {
                        1
                    };
                    if limit == 0 || limit > allowed {
                        return Err("invalid descriptor lookahead".into());
                    }
                    for index in 0..limit {
                        let script = branch
                            .at_derivation_index(index)?
                            .script_pubkey()
                            .into_bytes();
                        let derived = positions.entry(script).or_default();
                        if branch.has_wildcard() {
                            derived.push((entry_index, branch_index, index));
                        }
                    }
                }
            } else {
                let address =
                    Address::from_str(&entry.source)?.require_network(bitcoin_network(network))?;
                positions
                    .entry(address.script_pubkey().into_bytes())
                    .or_default();
            }
        }
        Ok(WatchScripts {
            scripts: positions.keys().cloned().collect(),
            positions,
        })
    }

    pub fn discover(
        &mut self,
        watch: &WatchScripts,
        block: &primitives::messages::BlockMessage,
    ) -> bool {
        let mut changed = false;
        for output in block.transactions.iter().flat_map(|tx| &tx.tx_out) {
            if let Some(positions) = watch.positions.get(&output.pk_script) {
                for &(entry, branch, index) in positions {
                    let limit = &mut self.entries[entry].limits[branch];
                    let next = (index + 1 + GAP_LIMIT).min(MAX_DESCRIPTOR_INDEX);
                    if next > *limit {
                        *limit = next;
                        changed = true;
                    }
                }
            }
        }
        changed
    }
}

fn address_from_uri(source: &str) -> Result<&str, WatchError> {
    let Some((scheme, target)) = source.split_once(':') else {
        return Ok(source);
    };
    if !scheme.eq_ignore_ascii_case("bitcoin") {
        return Ok(source);
    }
    let (address, query) = target.split_once('?').unwrap_or((target, ""));
    if query.split('&').any(|param| param.starts_with("req-")) {
        return Err("unsupported required parameter in the Bitcoin URI".into());
    }
    Ok(address)
}

fn unwrap_address_descriptor(source: &str) -> Result<&str, WatchError> {
    let (descriptor, checksum) = source
        .split_once('#')
        .map_or((source, None), |(body, sum)| (body, Some(sum)));
    let Some(address) = descriptor
        .strip_prefix("addr(")
        .and_then(|body| body.strip_suffix(')'))
    else {
        return Ok(source);
    };
    if let Some(checksum) = checksum {
        if miniscript::descriptor::checksum::desc_checksum(descriptor)? != checksum {
            return Err("invalid address descriptor checksum".into());
        }
    }
    Ok(address)
}

fn parse_descriptor(
    source: &str,
    network: Network,
) -> Result<Descriptor<DescriptorPublicKey>, WatchError> {
    use miniscript::ForEachKey;

    let descriptor = Descriptor::<DescriptorPublicKey>::from_str(source)
        .map_err(|_| "invalid or unsupported public output descriptor")?;
    let kind = bitcoin_network(network).into();
    if !descriptor.for_each_key(|key| match key {
        DescriptorPublicKey::Single(_) => true,
        DescriptorPublicKey::XPub(xpub) => xpub.xkey.network == kind,
        DescriptorPublicKey::MultiXPub(xpub) => xpub.xkey.network == kind,
    }) {
        return Err("descriptor extended keys are for another Bitcoin network".into());
    }
    Ok(descriptor)
}

fn xpub_descriptor(source: &str) -> Result<Option<String>, WatchError> {
    let Some(prefix) = source.get(..4) else {
        return Ok(None);
    };
    let (wrapped, version) = match prefix {
        "xpub" | "tpub" => (false, None),
        "zpub" => (false, Some([0x04, 0x88, 0xb2, 0x1e])),
        "ypub" => (true, Some([0x04, 0x88, 0xb2, 0x1e])),
        "vpub" => (false, Some([0x04, 0x35, 0x87, 0xcf])),
        "upub" => (true, Some([0x04, 0x35, 0x87, 0xcf])),
        _ => return Ok(None),
    };
    let key = if let Some(version) = version {
        let mut bytes = bs58::decode(source).with_check(None).into_vec()?;
        if bytes.len() != 78 {
            return Err("invalid extended public key length".into());
        }
        bytes[..4].copy_from_slice(&version);
        Xpub::decode(&bytes)?
    } else {
        Xpub::from_str(source)?
    };
    let desc = format!("wpkh({key}/<0;1>/*)");
    Ok(Some(if wrapped { format!("sh({desc})") } else { desc }))
}

pub fn bitcoin_network(network: Network) -> BitcoinNetwork {
    match network {
        Network::Mainnet => BitcoinNetwork::Bitcoin,
        Network::Testnet4 => BitcoinNetwork::Testnet4,
        Network::Signet => BitcoinNetwork::Signet,
        Network::Regtest => BitcoinNetwork::Regtest,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitcoin::{
        NetworkKind,
        bip32::{Xpriv, Xpub},
        secp256k1::Secp256k1,
    };
    use primitives::messages::{BlockHeader, BlockMessage, TxMessage};

    #[test]
    fn imports_bitcoin_uri_and_persists_the_name_per_network() {
        let address = "bc1q4926xyyuvssxggh6smzvkgcu6qc0jgc4j0nr54";
        let mut profile = WatchProfile::default();
        profile
            .add(
                WatchRequest {
                    source: format!("bitcoin:{address}?amount=0.25&label=example"),
                    label: "Donation".into(),
                    start_height: Some(974856),
                },
                Network::Mainnet,
            )
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallet.sqlite3");
        profile.save(&path, Network::Mainnet).unwrap();
        let restored = WatchProfile::load(&path, Network::Mainnet).unwrap();
        assert_eq!(restored.start_height(), Some(974856));
        assert_eq!(restored.labels(crate::language::Language::En), ["Donation"]);
        assert_eq!(restored.scripts(Network::Mainnet).unwrap().scripts.len(), 1);
        assert!(
            WatchProfile::load(&path, Network::Regtest)
                .unwrap()
                .entries
                .is_empty()
        );
        assert!(address_from_uri(&format!("bitcoin:{address}?req-extra=1")).is_err());
    }

    #[test]
    fn testnet4_watch_profile_is_isolated_from_other_networks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wallet.sqlite3");
        let key = Xpriv::new_master(NetworkKind::Test, &[31; 32]).unwrap();
        let xpub = Xpub::from_priv(&Secp256k1::new(), &key);
        let descriptor = format!("wpkh({xpub}/<0;1>/*)");

        for (network, label, height) in [
            (Network::Testnet4, "testnet4", 100),
            (Network::Signet, "signet", 200),
            (Network::Regtest, "regtest", 300),
        ] {
            let mut profile = WatchProfile::default();
            profile.add(WatchRequest {
                source: descriptor.clone(),
                label: label.into(),
                start_height: Some(height),
            }, network).unwrap();
            profile.save(&path, network).unwrap();
        }

        for (network, label, height) in [
            (Network::Testnet4, "testnet4", 100),
            (Network::Signet, "signet", 200),
            (Network::Regtest, "regtest", 300),
        ] {
            let restored = WatchProfile::load(&path, network).unwrap();
            assert_eq!(restored.labels(crate::language::Language::En), [label]);
            assert_eq!(restored.start_height(), Some(height));
            assert_eq!(restored.scripts(network).unwrap().scripts.len(), 40);
        }
        assert!(WatchProfile::load(&path, Network::Mainnet).unwrap().entries.is_empty());
    }

    #[test]
    fn extends_only_the_descriptor_branch_used_at_the_gap_boundary() {
        let key = Xpriv::new_master(NetworkKind::Test, &[29; 32]).unwrap();
        let xpub = Xpub::from_priv(&Secp256k1::new(), &key);
        let mut profile = WatchProfile::default();
        let source = format!("tr({xpub}/<0;1>/*)");
        profile
            .add(
                WatchRequest {
                    source,
                    label: String::new(),
                    start_height: None,
                },
                Network::Regtest,
            )
            .unwrap();
        let watch = profile.scripts(Network::Regtest).unwrap();
        assert_eq!(watch.scripts.len(), 40);
        let last = watch
            .positions
            .iter()
            .find(|(_, positions)| positions.contains(&(0, 0, 19)))
            .unwrap()
            .0;
        let script_len = last.len() as u8;
        let mut tx = vec![1, 0, 0, 0, 1];
        tx.extend([0; 36]);
        tx.extend([0, 0xff, 0xff, 0xff, 0xff, 1]);
        tx.extend(50_000u64.to_le_bytes());
        tx.push(script_len);
        tx.extend(last);
        tx.extend([0; 4]);
        let block = BlockMessage {
            header: BlockHeader::read_from_disk(&mut [0u8; 80].as_slice()).unwrap(),
            transactions: vec![TxMessage::read(&mut tx.as_slice()).unwrap()],
        };
        assert!(profile.discover(&watch, &block));
        assert_eq!(profile.entries[0].limits, [40, 20]);
        assert_eq!(profile.scripts(Network::Regtest).unwrap().scripts.len(), 60);
        let private = format!("wpkh({key}/0/*)");
        assert!(parse_descriptor(&private, Network::Regtest).is_err());
    }
}
