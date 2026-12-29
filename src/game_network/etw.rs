use super::{Failure, Packet, Transport};
use crate::kernel_trace::{Event, Trace, TraceError, same_provider};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_NO_SYSTEM_RESOURCES, ERROR_PRIVILEGE_NOT_HELD,
};
use windows_sys::Win32::System::Diagnostics::Etw::{
    EVENT_TRACE_FLAG_NETWORK_TCPIP, TcpIpGuid, UdpIpGuid,
};
use windows_sys::core::GUID;

const SESSION_NAME: &str = "ARGOS-Network-d4d4efeb-5a91-4eae-a78d-2ac4c6a96ad6";

pub(super) fn start(
    mut callback: impl FnMut(i64, Packet) + Send + 'static,
) -> Result<Trace, TraceError> {
    Trace::open(
        SESSION_NAME,
        GUID::from_u128(0xd4d4efeb_5a91_4eae_a78d_2ac4c6a96ad6),
        EVENT_TRACE_FLAG_NETWORK_TCPIP,
        move |event| {
            if let Some((packet, _)) = network_event(event) {
                callback(event.header.TimeStamp, packet);
            }
        },
    )
}

pub(super) fn trace_failure(error: TraceError) -> Failure {
    match error.code {
        Some(ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD) => Failure::PermissionDenied(
            "Windows negou acesso à descoberta de ping por ETW. Nova tentativa automática",
        ),
        Some(ERROR_ALREADY_EXISTS) => {
            Failure::Other("Outra instância do ARGOS já está capturando a rede".into())
        }
        Some(ERROR_NO_SYSTEM_RESOURCES) => {
            Failure::Other("O Windows atingiu o limite de sessões de captura".into())
        }
        _ => Failure::Other(format!("Falha na descoberta de ping por ETW ({error})")),
    }
}

pub(super) fn network_event(record: &Event<'_>) -> Option<(Packet, u32)> {
    let header = record.header;
    let descriptor = &header.EventDescriptor;
    if descriptor.Version != 2 {
        return None;
    }
    let transport = if same_provider(&header.ProviderId, &TcpIpGuid) {
        Transport::Tcp
    } else if same_provider(&header.ProviderId, &UdpIpGuid) {
        Transport::Udp
    } else {
        return None;
    };
    let data = record.data;
    let packet = decode_packet(transport, descriptor.Opcode, data)?;
    Some((packet, u32::from_le_bytes(read(data, 4)?)))
}

fn decode_packet(transport: Transport, opcode: u8, data: &[u8]) -> Option<Packet> {
    // The classic TCP/IP and UDP/IP MOF events have a common prefix for send and receive.
    let (ipv6, inbound) = match opcode {
        10 => (false, false),
        11 => (false, true),
        26 => (true, false),
        27 => (true, true),
        _ => return None,
    };
    let pid = u32::from_le_bytes(data.first_chunk().copied()?);
    let (destination, source, ports) = if ipv6 {
        (
            IpAddr::V6(Ipv6Addr::from(read(data, 8)?)),
            IpAddr::V6(Ipv6Addr::from(read(data, 24)?)),
            40,
        )
    } else {
        (
            IpAddr::V4(Ipv4Addr::from(read(data, 8)?)),
            IpAddr::V4(Ipv4Addr::from(read(data, 12)?)),
            16,
        )
    };
    let destination = SocketAddr::new(destination, u16::from_be_bytes(read(data, ports)?));
    let source = SocketAddr::new(source, u16::from_be_bytes(read(data, ports + 2)?));
    // TCP receive events keep the local socket in the source fields. UDP receives use
    // packet direction instead, so their destination is the local socket.
    let (local, remote) = if inbound && matches!(transport, Transport::Udp) {
        (destination, source)
    } else {
        (source, destination)
    };
    Some(Packet {
        pid,
        transport,
        local,
        remote,
        inbound,
    })
}

fn read<const N: usize>(data: &[u8], offset: usize) -> Option<[u8; N]> {
    data.get(offset..)?.first_chunk().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_only_flags_windows_permission_errors_as_requiring_admin() {
        for code in [ERROR_ACCESS_DENIED, ERROR_PRIVILEGE_NOT_HELD] {
            assert!(
                trace_failure(TraceError {
                    stage: "StartTraceW",
                    code: Some(code)
                })
                .requires_admin()
            );
        }
        for code in [ERROR_ALREADY_EXISTS, ERROR_NO_SYSTEM_RESOURCES] {
            assert!(
                !trace_failure(TraceError {
                    stage: "StartTraceW",
                    code: Some(code)
                })
                .requires_admin()
            );
        }
    }

    #[test]
    fn volume_matches_pid_and_size_in_both_directions_and_skips_loopback() {
        use windows_sys::Win32::System::Diagnostics::Etw::EVENT_HEADER;
        let mut header = EVENT_HEADER::default();
        header.EventDescriptor.Version = 2;
        let mut data = [
            0x34, 0x12, 0, 0, 0x01, 0x10, 0, 0, 192, 0, 2, 1, 10, 0, 0, 1, 0x69, 0x87, 0xc0, 1,
        ];
        for provider in [TcpIpGuid, UdpIpGuid] {
            header.ProviderId = provider;
            for op in [10, 11] {
                header.EventDescriptor.Opcode = op;
                assert_eq!(
                    super::super::transfer(&Event {
                        header: &header,
                        data: &data
                    }),
                    Some((0x1234, 4097))
                );
            }
        }
        data[12..16].copy_from_slice(&[127, 0, 0, 1]);
        assert_eq!(
            super::super::transfer(&Event {
                header: &header,
                data: &data
            }),
            None
        );
    }

    #[test]
    fn normalizes_tcp_and_udp_ipv4_directions() {
        let data = [
            0x34, 0x12, 0, 0, 32, 0, 0, 0, 192, 0, 2, 1, 10, 0, 0, 1, 0x69, 0x87, 0xc0, 0x01,
        ];
        let remote: SocketAddr = "192.0.2.1:27015".parse().unwrap();
        let local: SocketAddr = "10.0.0.1:49153".parse().unwrap();
        for (transport, opcode, expected_local, expected_remote) in [
            (Transport::Tcp, 10, local, remote),
            (Transport::Tcp, 11, local, remote),
            (Transport::Udp, 10, local, remote),
            (Transport::Udp, 11, remote, local),
        ] {
            let packet = decode_packet(transport, opcode, &data).unwrap();
            assert_eq!(packet.pid, 0x1234);
            assert_eq!(packet.local, expected_local);
            assert_eq!(packet.remote, expected_remote);
            assert_eq!(packet.inbound, opcode == 11);
        }
    }

    #[test]
    fn decodes_ipv6_and_rejects_incomplete_or_unrelated_events() {
        let remote: Ipv6Addr = "2001:db8::1".parse().unwrap();
        let local: Ipv6Addr = "fd00::2".parse().unwrap();
        let mut data = [0; 44];
        data[8..24].copy_from_slice(&local.octets());
        data[24..40].copy_from_slice(&remote.octets());
        data[40..42].copy_from_slice(&49153u16.to_be_bytes());
        data[42..44].copy_from_slice(&27015u16.to_be_bytes());
        let packet = decode_packet(Transport::Udp, 27, &data).unwrap();
        assert!(packet.inbound);
        assert_eq!(packet.local, SocketAddr::new(local.into(), 49153));
        assert_eq!(packet.remote, SocketAddr::new(remote.into(), 27015));
        assert!(decode_packet(Transport::Udp, 27, &data[..43]).is_none());
        assert!(decode_packet(Transport::Tcp, 28, &data).is_none());
    }
}
