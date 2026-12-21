//! Pico Ledger v1 USB CDC descriptor export. The descriptor is private wallet metadata.
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const HEADER_LEN: usize = 12;
const MAX_PAYLOAD: usize = 16_384;
const REQUEST_ID: u16 = 1;
const APPROVAL_WAIT: Duration = Duration::from_secs(300);
const FRAME_WAIT: Duration = Duration::from_secs(5);

/// Errors deliberately contain neither device responses nor serial port names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PicoUsbError {
    Enumeration,
    Open,
    Io,
    Timeout,
    InvalidResponse,
    DeviceRejected,
    WrongPort,
    Cancelled,
}

impl std::fmt::Display for PicoUsbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Enumeration => "Could not list serial ports",
            Self::Open => "Could not open serial port",
            Self::Io => "Serial communication failed",
            Self::Timeout => "Device response timed out",
            Self::InvalidResponse => "Invalid device response",
            Self::DeviceRejected => "Device rejected descriptor export",
            Self::Cancelled => "USB request cancelled",
            Self::WrongPort => "No Pico protocol response on this port",
        })
    }
}
impl std::error::Error for PicoUsbError {}

/// List serial ports for explicit selection. Do not rely on CDC interface ordering.
pub fn ports() -> Result<Vec<String>, PicoUsbError> {
    let mut names: Vec<_> = serialport::available_ports()
        .map_err(|_| PicoUsbError::Enumeration)?
        .into_iter()
        .map(|p| p.port_name)
        .collect();
    names.sort();
    Ok(names)
}

/// Block while waiting for physical approval, up to 300 seconds.
pub fn export_descriptor(port: &str, cancelled: &AtomicBool) -> Result<String, PicoUsbError> {
    check_cancelled(cancelled)?;
    let mut port = serialport::new(port, 115_200)
        .timeout(Duration::from_millis(200))
        .open()
        .map_err(|_| PicoUsbError::Open)?;
    port.write_data_terminal_ready(true)
        .map_err(|_| PicoUsbError::Io)?;
    let result = exchange(&mut *port, cancelled);
    let _ = port.write_data_terminal_ready(false);
    result
}

fn exchange(
    port: &mut (impl Read + Write + ?Sized),
    cancelled: &AtomicBool,
) -> Result<String, PicoUsbError> {
    check_cancelled(cancelled)?;
    let ping = [b'P', b'I', b'C', b'O', 1, 1, 1, 0, 0, 0, 0, 0];
    port.write_all(&ping).map_err(|_| PicoUsbError::Io)?;
    port.flush().map_err(|_| PicoUsbError::Io)?;
    read_response(port, Duration::from_secs(2), FRAME_WAIT, cancelled, 0x81).map_err(|e| {
        if e == PicoUsbError::Cancelled {
            e
        } else {
            PicoUsbError::WrongPort
        }
    })?;
    check_cancelled(cancelled)?;
    let request = [b'P', b'I', b'C', b'O', 1, 3, 1, 0, 0, 0, 0, 0];
    port.write_all(&request).map_err(|_| PicoUsbError::Io)?;
    port.flush().map_err(|_| PicoUsbError::Io)?;
    let descriptor = read_response(port, APPROVAL_WAIT, FRAME_WAIT, cancelled, 0x83)?;
    validate_descriptor(&descriptor)?;
    Ok(descriptor)
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), PicoUsbError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(PicoUsbError::Cancelled)
    } else {
        Ok(())
    }
}

fn read_response(
    port: &mut (impl Read + ?Sized),
    approval: Duration,
    frame: Duration,
    cancelled: &AtomicBool,
    expected_kind: u8,
) -> Result<String, PicoUsbError> {
    let mut header = [0; HEADER_LEN];
    let deadline = Instant::now() + approval;
    read_until(port, &mut header[..1], deadline, cancelled)?;
    let frame_deadline = Instant::now() + frame;
    read_until(port, &mut header[1..], frame_deadline, cancelled)?;
    if &header[..4] != b"PICO"
        || header[4] != 1
        || u16::from_le_bytes([header[6], header[7]]) != REQUEST_ID
    {
        return Err(PicoUsbError::InvalidResponse);
    }
    let len = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
    if len > MAX_PAYLOAD || (header[5] != expected_kind && header[5] != 0xff) {
        return Err(PicoUsbError::InvalidResponse);
    }
    let mut payload = vec![0; len];
    read_until(port, &mut payload, frame_deadline, cancelled)?;
    if header[5] == 0xff {
        return Err(PicoUsbError::DeviceRejected);
    }
    if (expected_kind == 0x83 && payload.is_empty())
        || (expected_kind == 0x81 && !payload.is_empty())
    {
        return Err(PicoUsbError::InvalidResponse);
    }
    String::from_utf8(payload).map_err(|_| PicoUsbError::InvalidResponse)
}

// Accept only the public account form exported by the current firmware. Parse with
// miniscript as well as checking the exact origin and branch structure.
fn validate_descriptor(descriptor: &str) -> Result<(), PicoUsbError> {
    let body = descriptor
        .strip_prefix("wpkh([")
        .and_then(|s| s.strip_suffix("/<0;1>/*)"))
        .ok_or(PicoUsbError::InvalidResponse)?;
    let (origin, key) = body.split_once(']').ok_or(PicoUsbError::InvalidResponse)?;
    let (fingerprint, path) = origin
        .split_once('/')
        .ok_or(PicoUsbError::InvalidResponse)?;
    if fingerprint.len() != 8
        || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
        || path != "84h/1h/0h"
        || !key.starts_with("tpub")
    {
        return Err(PicoUsbError::InvalidResponse);
    }
    key.parse::<bitcoin::bip32::Xpub>()
        .map_err(|_| PicoUsbError::InvalidResponse)?;
    descriptor
        .parse::<miniscript::Descriptor<miniscript::DescriptorPublicKey>>()
        .map_err(|_| PicoUsbError::InvalidResponse)?;
    Ok(())
}

fn read_until(
    port: &mut (impl Read + ?Sized),
    mut bytes: &mut [u8],
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Result<(), PicoUsbError> {
    while !bytes.is_empty() {
        if cancelled.load(Ordering::Relaxed) {
            return Err(PicoUsbError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(PicoUsbError::Timeout);
        }
        match port.read(bytes) {
            Ok(0) => return Err(PicoUsbError::Io),
            Ok(n) => bytes = &mut bytes[n..],
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue;
            }
            Err(_) => return Err(PicoUsbError::Io),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn response(kind: u8, id: u16, payload: &[u8]) -> Vec<u8> {
        let mut bytes = b"PICO".to_vec();
        bytes.extend([1, kind]);
        bytes.extend(id.to_le_bytes());
        bytes.extend((payload.len() as u32).to_le_bytes());
        bytes.extend(payload);
        bytes
    }
    fn decode(bytes: Vec<u8>) -> Result<String, PicoUsbError> {
        read_response(
            &mut Cursor::new(bytes),
            Duration::from_secs(1),
            Duration::from_secs(1),
            &AtomicBool::new(false),
            0x83,
        )
    }
    #[test]
    fn descriptor_frame() {
        assert_eq!(
            decode(response(0x83, 1, b"wpkh(test)")),
            Ok("wpkh(test)".into())
        );
    }
    #[test]
    fn rejects_bad_frames_and_sanitizes_errors() {
        assert_eq!(
            decode(response(0xff, 1, b"private device message")),
            Err(PicoUsbError::DeviceRejected)
        );
        assert!(!PicoUsbError::DeviceRejected.to_string().contains("private"));
        assert_eq!(
            decode(response(0x83, 2, b"x")),
            Err(PicoUsbError::InvalidResponse)
        );
        assert_eq!(
            decode(response(0x81, 1, b"x")),
            Err(PicoUsbError::InvalidResponse)
        );
        assert_eq!(
            decode(response(0x83, 1, &[0xff])),
            Err(PicoUsbError::InvalidResponse)
        );
        let mut oversized = response(0x83, 1, b"");
        oversized[8..12].copy_from_slice(&((MAX_PAYLOAD as u32) + 1).to_le_bytes());
        assert_eq!(decode(oversized), Err(PicoUsbError::InvalidResponse));
        let mut bad = response(0x83, 1, b"x");
        bad[0] = 0;
        assert_eq!(decode(bad), Err(PicoUsbError::InvalidResponse));
        assert_eq!(decode(vec![b'P']), Err(PicoUsbError::Io));
    }
    #[test]
    fn validates_public_descriptor_shape() {
        let secp = bitcoin::secp256k1::Secp256k1::new();
        let secret =
            bitcoin::bip32::Xpriv::new_master(bitcoin::Network::Testnet, &[42; 32]).unwrap();
        let public = bitcoin::bip32::Xpub::from_priv(&secp, &secret);
        let valid = format!("wpkh([01234567/84h/1h/0h]{public}/<0;1>/*)");
        assert_eq!(validate_descriptor(&valid), Ok(()));
        assert_eq!(
            validate_descriptor(&valid.replace("/<0;1>/*", "/0/*")),
            Err(PicoUsbError::InvalidResponse)
        );
        assert_eq!(
            validate_descriptor(&valid.replace("84h/1h", "84h/0h")),
            Err(PicoUsbError::InvalidResponse)
        );
        assert_eq!(
            validate_descriptor(&valid.replace(&public.to_string(), &secret.to_string())),
            Err(PicoUsbError::InvalidResponse)
        );
    }
    #[test]
    fn fragmented_frame() {
        struct Fragmented(Cursor<Vec<u8>>);
        impl Read for Fragmented {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                self.0.read(&mut buf[..1])
            }
        }
        let mut port = Fragmented(Cursor::new(response(0x83, 1, b"fragment")));
        assert_eq!(
            read_response(
                &mut port,
                Duration::from_secs(1),
                Duration::from_secs(1),
                &AtomicBool::new(false),
                0x83
            ),
            Ok("fragment".into())
        );
    }
    #[test]
    fn timeout_is_bounded() {
        struct Timeout;
        impl Read for Timeout {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::TimedOut.into())
            }
        }
        assert_eq!(
            read_response(
                &mut Timeout,
                Duration::ZERO,
                Duration::ZERO,
                &AtomicBool::new(false),
                0x83
            ),
            Err(PicoUsbError::Timeout)
        );
    }
    #[test]
    fn cancelled_read_returns_before_consuming_late_response() {
        let cancelled = AtomicBool::new(true);
        let mut port = Cursor::new(response(0x83, 1, b"late"));
        assert_eq!(
            read_response(
                &mut port,
                Duration::from_secs(1),
                Duration::from_secs(1),
                &cancelled,
                0x83
            ),
            Err(PicoUsbError::Cancelled)
        );
        assert_eq!(port.position(), 0);
    }

    #[test]
    fn pong_must_be_empty() {
        assert_eq!(
            read_response(
                &mut Cursor::new(response(0x81, 1, b"")),
                Duration::from_secs(1),
                Duration::from_secs(1),
                &AtomicBool::new(false),
                0x81
            ),
            Ok(String::new())
        );
        assert_eq!(
            read_response(
                &mut Cursor::new(response(0x81, 1, b"unexpected")),
                Duration::from_secs(1),
                Duration::from_secs(1),
                &AtomicBool::new(false),
                0x81
            ),
            Err(PicoUsbError::InvalidResponse)
        );
    }
    #[test]
    fn cancel_during_pong_does_not_send_export() {
        struct Port<'a> {
            response: Cursor<Vec<u8>>,
            written: Vec<u8>,
            cancelled: &'a AtomicBool,
        }
        impl Read for Port<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.response.read(buf)?;
                if self.response.position() == HEADER_LEN as u64 {
                    self.cancelled.store(true, Ordering::Relaxed);
                }
                Ok(n)
            }
        }
        impl Write for Port<'_> {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.written.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let cancelled = AtomicBool::new(false);
        let mut port = Port {
            response: Cursor::new(response(0x81, 1, b"")),
            written: Vec::new(),
            cancelled: &cancelled,
        };
        assert_eq!(
            exchange(&mut port, &cancelled),
            Err(PicoUsbError::Cancelled)
        );
        assert_eq!(
            port.written,
            [b'P', b'I', b'C', b'O', 1, 1, 1, 0, 0, 0, 0, 0]
        );
        port.written.clear();
        assert_eq!(
            exchange(&mut port, &cancelled),
            Err(PicoUsbError::Cancelled)
        );
        assert!(port.written.is_empty());
        assert_eq!(
            export_descriptor("unused", &cancelled),
            Err(PicoUsbError::Cancelled)
        );
    }
}
