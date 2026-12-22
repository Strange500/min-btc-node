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

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct WatchEntry {
    label: String,
    source: String,
    start_height: u32,
    descriptor: bool,
    #[serde(default)]
    limits: Vec<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchProfile {
    entries: Vec<WatchEntry>,
}

/// A receive-capable source and its exclusive, already tracked index limit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiveSource {
    pub entry_index: usize,
    pub label: String,
    pub limit: u32,
    /// An originless account key requires the user to verify its derivation.
    pub assumed_account: bool,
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

    pub fn receive_sources(&self, network: Network) -> Vec<ReceiveSource> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(entry_index, entry)| {
                let (_, assumed_account) = receive_branch(entry, network).ok()?;
                Some(ReceiveSource {
                    entry_index,
                    label: entry.label.clone(),
                    limit: entry.limits[0],
                    assumed_account,
                })
            })
            .collect()
    }

    pub fn receive_address(
        &self,
        network: Network,
        entry_index: usize,
        index: u32,
    ) -> Result<Address, WatchError> {
        let entry = self
            .entries
            .get(entry_index)
            .ok_or("unknown watch source")?;
        let (branch, _) = receive_branch(entry, network)?;
        if index >= entry.limits[0] {
            return Err("receive index is outside tracked lookahead".into());
        }
        Ok(branch
            .at_derivation_index(index)?
            .address(bitcoin_network(network))?)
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

/// Accept only the Pico BIP84 account multipath or an originless account key.
/// The exact multipath order is required so branch zero is explicitly receive.
fn receive_branch(
    entry: &WatchEntry,
    network: Network,
) -> Result<(Descriptor<DescriptorPublicKey>, bool), WatchError> {
    if network == Network::Mainnet || !entry.descriptor {
        return Err("receive requires a test-network account descriptor".into());
    }
    let descriptor = parse_descriptor(&entry.source, network)?;
    let canonical = descriptor.to_string();
    let body = canonical.split('#').next().unwrap_or_default();
    let key = body
        .strip_prefix("wpkh(")
        .and_then(|s| s.strip_suffix(')'))
        .and_then(|s| s.strip_suffix("/<0;1>/*"))
        .ok_or("unsupported receive descriptor")?;
    let (key, assumed_account) = if let Some(origin) = key.strip_prefix('[') {
        let (origin, key) = origin.split_once(']').ok_or("invalid account origin")?;
        let mut parts = origin.split('/');
        let fingerprint = parts.next().unwrap_or_default();
        let path: Vec<_> = parts.collect();
        if fingerprint.len() != 8
            || !fingerprint.bytes().all(|c| c.is_ascii_hexdigit())
            || (path != ["84h", "1h", "0h"] && path != ["84'", "1'", "0'"])
        {
            return Err("unsupported account origin".into());
        }
        (key, false)
    } else {
        (key, true)
    };
    let xpub = Xpub::from_str(key).map_err(|_| "invalid account key")?;
    if xpub.network != bitcoin::NetworkKind::Test {
        return Err("account key is not for testnet".into());
    }
    // Serialized metadata is not proof of origin, but inconsistent account keys
    // must not be presented as Pico-compatible.
    if xpub.depth != 3 || xpub.child_number != (bitcoin::bip32::ChildNumber::Hardened { index: 0 })
    {
        return Err("expected a depth-3 account zero extended public key".into());
    }
    let mut branches = descriptor.into_single_descriptors()?;
    if branches.len() != 2
        || entry.limits.len() != 2
        || entry
            .limits
            .iter()
            .any(|&limit| limit == 0 || limit > MAX_DESCRIPTOR_INDEX)
    {
        return Err("invalid descriptor lookahead".into());
    }
    Ok((branches.remove(0), assumed_account))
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

    // Public test fixture: SLIP-0014, Bitcoin Testnet SegWit / BIP84.
    const ACCOUNT: &str = "tpubDCZB6sR48s4T5Cr8qHUYSZEFCQMMHRg8AoVKVmvcAP5bRw7ArDKeoNwKAJujV3xCPkBvXH5ejSgbgyN6kREmF7sMd41NdbuHa8n1DZNxSMg";

    fn profile_with(source: String) -> WatchProfile {
        let mut profile = WatchProfile::default();
        profile
            .add(
                WatchRequest {
                    label: "Pico".into(),
                    source,
                    start_height: None,
                },
                Network::Testnet4,
            )
            .unwrap();
        profile
    }

    #[test]
    fn receive_vector_bounds_and_scanned_scripts() {
        let descriptor = format!("wpkh([5c9e228d/84h/1h/0h]{ACCOUNT}/<0;1>/*)");
        let mut profile = profile_with(descriptor);
        let sources = profile.receive_sources(Network::Testnet4);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].limit, 20);
        assert!(!sources[0].assumed_account);
        assert_eq!(
            profile
                .receive_address(Network::Testnet4, 0, 0)
                .unwrap()
                .to_string(),
            "tb1qkvwu9g3k2pdxewfqr7syz89r3gj557l3uuf9r9"
        );
        assert_eq!(
            profile
                .receive_address(Network::Testnet4, 0, 1)
                .unwrap()
                .to_string(),
            "tb1qldlynaqp0hy4zc2aag3pkenzvxy65saesxw3wd"
        );
        let watch = profile.scripts(Network::Testnet4).unwrap();
        for index in 0..20 {
            let script = profile
                .receive_address(Network::Testnet4, 0, index)
                .unwrap()
                .script_pubkey()
                .into_bytes();
            assert!(watch.positions[&script].contains(&(0, 0, index)));
        }
        assert!(profile.receive_address(Network::Testnet4, 0, 20).is_err());
        assert!(
            profile
                .receive_address(Network::Testnet4, 0, u32::MAX)
                .is_err()
        );
        assert!(profile.receive_address(Network::Mainnet, 0, 0).is_err());
        assert!(profile.receive_address(Network::Testnet4, 1, 0).is_err());
        let script = profile
            .receive_address(Network::Testnet4, 0, 19)
            .unwrap()
            .script_pubkey()
            .into_bytes();
        let mut tx = vec![1, 0, 0, 0, 1];
        tx.extend([0; 36]);
        tx.extend([0, 0xff, 0xff, 0xff, 0xff, 1]);
        tx.extend(50_000u64.to_le_bytes());
        tx.push(script.len() as u8);
        tx.extend(script);
        tx.extend([0; 4]);
        let block = BlockMessage {
            header: BlockHeader::read_from_disk(&mut [0u8; 80].as_slice()).unwrap(),
            transactions: vec![TxMessage::read(&mut tx.as_slice()).unwrap()],
        };
        assert!(profile.discover(&watch, &block));
        assert_eq!(profile.receive_sources(Network::Testnet4)[0].limit, 40);
        let script = profile
            .receive_address(Network::Testnet4, 0, 39)
            .unwrap()
            .script_pubkey()
            .into_bytes();
        assert!(
            profile.scripts(Network::Testnet4).unwrap().positions[&script].contains(&(0, 0, 39))
        );
        assert!(profile.receive_address(Network::Testnet4, 0, 40).is_err());
    }

    #[test]
    fn pico_receive_networks_and_tracking() {
        for network in [Network::Testnet4, Network::Signet, Network::Regtest] {
            for source in [
                format!("wpkh([5c9e228d/84h/1h/0h]{ACCOUNT}/<0;1>/*)"),
                ACCOUNT.to_owned(),
            ] {
                let mut profile = WatchProfile::default();
                profile
                    .add(
                        WatchRequest {
                            label: "Pico".into(),
                            source,
                            start_height: None,
                        },
                        network,
                    )
                    .unwrap();
                assert_eq!(profile.receive_sources(network).len(), 1);
                assert_eq!(profile.receive_sources(network)[0].limit, 20);
                let first = profile.receive_address(network, 0, 0).unwrap();
                assert!(
                    first
                        .to_string()
                        .starts_with(if network == Network::Regtest {
                            "bcrt1"
                        } else {
                            "tb1"
                        })
                );
                let expected = Address::from_str("tb1qkvwu9g3k2pdxewfqr7syz89r3gj557l3uuf9r9")
                    .unwrap()
                    .require_network(BitcoinNetwork::Testnet4)
                    .unwrap();
                assert_eq!(first.script_pubkey(), expected.script_pubkey());
                if network != Network::Regtest {
                    assert_eq!(first.to_string(), expected.to_string());
                }
                let watch = profile.scripts(network).unwrap();
                for index in 0..20 {
                    let script = profile
                        .receive_address(network, 0, index)
                        .unwrap()
                        .script_pubkey()
                        .into_bytes();
                    assert!(watch.positions[&script].contains(&(0, 0, index)));
                }
                assert!(profile.receive_address(network, 0, 20).is_err());
                assert!(profile.receive_address(network, 0, u32::MAX).is_err());
                assert!(profile.receive_sources(Network::Mainnet).is_empty());
                assert!(profile.receive_address(Network::Mainnet, 0, 0).is_err());
                let output = profile
                    .receive_address(network, 0, 19)
                    .unwrap()
                    .script_pubkey()
                    .into_bytes();
                let mut tx = vec![1, 0, 0, 0, 1];
                tx.extend([0; 36]);
                tx.extend([0, 0xff, 0xff, 0xff, 0xff, 1]);
                tx.extend(50_000u64.to_le_bytes());
                tx.push(output.len() as u8);
                tx.extend(output);
                tx.extend([0; 4]);
                let block = BlockMessage {
                    header: BlockHeader::read_from_disk(&mut [0u8; 80].as_slice()).unwrap(),
                    transactions: vec![TxMessage::read(&mut tx.as_slice()).unwrap()],
                };
                assert!(profile.discover(&watch, &block));
                assert_eq!(profile.receive_sources(network)[0].limit, 40);
                let script = profile
                    .receive_address(network, 0, 39)
                    .unwrap()
                    .script_pubkey()
                    .into_bytes();
                assert!(profile.scripts(network).unwrap().positions[&script].contains(&(0, 0, 39)));
                assert!(profile.receive_address(network, 0, 40).is_err());
            }
        }
    }

    #[test]
    fn pico_descriptor_semantics_apply_on_all_test_networks() {
        for network in [Network::Testnet4, Network::Signet, Network::Regtest] {
            for source in [
                format!("wpkh([12345678/49h/1h/0h]{ACCOUNT}/<0;1>/*)"),
                format!("wpkh({ACCOUNT}/<1;0>/*)"),
                format!("wpkh({ACCOUNT}/0/*)"),
                format!("tr({ACCOUNT}/<0;1>/*)"),
            ] {
                let mut profile = WatchProfile::default();
                profile
                    .add(
                        WatchRequest {
                            label: String::new(),
                            source,
                            start_height: None,
                        },
                        network,
                    )
                    .unwrap();
                assert!(profile.receive_sources(network).is_empty());
                assert!(profile.receive_address(network, 0, 0).is_err());
            }
        }
    }

    #[test]
    fn receive_sources_reject_unsupported_shapes_and_disambiguate() {
        let mut profile = profile_with(ACCOUNT.into());
        assert!(profile.receive_sources(Network::Testnet4)[0].assumed_account);
        let key = Xpriv::new_master(NetworkKind::Test, &[31; 32]).unwrap();
        let account = key
            .derive_priv(
                &Secp256k1::new(),
                &"m/84h/1h/0h"
                    .parse::<bitcoin::bip32::DerivationPath>()
                    .unwrap(),
            )
            .unwrap();
        let other = Xpub::from_priv(&Secp256k1::new(), &account);
        profile
            .add(
                WatchRequest {
                    source: format!("wpkh([12345678/84h/1h/0h]{other}/<0;1>/*)"),
                    label: "Pico".into(),
                    start_height: None,
                },
                Network::Testnet4,
            )
            .unwrap();
        let sources = profile.receive_sources(Network::Testnet4);
        assert_eq!(
            sources.iter().map(|s| s.entry_index).collect::<Vec<_>>(),
            [0, 1]
        );
        assert_ne!(
            profile.receive_address(Network::Testnet4, 0, 0).unwrap(),
            profile.receive_address(Network::Testnet4, 1, 0).unwrap()
        );
        for source in [
            format!("wpkh([12345678/49h/1h/0h]{ACCOUNT}/<0;1>/*)"),
            format!("wpkh({ACCOUNT}/<1;0>/*)"),
            format!("wpkh({ACCOUNT}/0/*)"),
            format!("tr({ACCOUNT}/<0;1>/*)"),
        ] {
            let rejected = profile_with(source);
            assert!(rejected.receive_sources(Network::Testnet4).is_empty());
            assert!(rejected.receive_address(Network::Testnet4, 0, 0).is_err());
        }
        assert!(profile.receive_sources(Network::Mainnet).is_empty());
        profile.entries[0].limits.clear();
        assert!(profile.receive_address(Network::Testnet4, 0, 0).is_err());
    }

    #[test]
    fn receive_rejects_inconsistent_account_key_metadata() {
        let secp = Secp256k1::new();
        let master = Xpriv::new_master(NetworkKind::Test, &[72; 32]).unwrap();
        for path in [
            "m",
            "m/84h/1h",
            "m/84h/1h/1h",
            "m/84h/1h/0",
            "m/84h/1h/0h/0",
        ] {
            let key = master
                .derive_priv(
                    &secp,
                    &path.parse::<bitcoin::bip32::DerivationPath>().unwrap(),
                )
                .unwrap();
            let xpub = Xpub::from_priv(&secp, &key);
            for source in [
                format!("wpkh([12345678/84h/1h/0h]{xpub}/<0;1>/*)"),
                format!("wpkh({xpub}/<0;1>/*)"),
            ] {
                let profile = profile_with(source);
                assert!(
                    profile.receive_sources(Network::Testnet4).is_empty(),
                    "{path}"
                );
                assert!(
                    profile.receive_address(Network::Testnet4, 0, 0).is_err(),
                    "{path}"
                );
            }
        }
        // The independent SLIP-0014 account vector is accepted without origin too.
        let profile = profile_with(ACCOUNT.into());
        assert_eq!(
            profile
                .receive_address(Network::Testnet4, 0, 0)
                .unwrap()
                .to_string(),
            "tb1qkvwu9g3k2pdxewfqr7syz89r3gj557l3uuf9r9"
        );
    }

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
            profile
                .add(
                    WatchRequest {
                        source: descriptor.clone(),
                        label: label.into(),
                        start_height: Some(height),
                    },
                    network,
                )
                .unwrap();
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
        assert!(
            WatchProfile::load(&path, Network::Mainnet)
                .unwrap()
                .entries
                .is_empty()
        );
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
