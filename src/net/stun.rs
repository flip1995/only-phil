//! A minimal STUN binding request (RFC 8489) to learn the public IPv4 address.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use anyhow::Context as _;
use tokio::net::UdpSocket;

const MAGIC_COOKIE: u32 = 0x2112_A442;
pub const CLOUDFLARE_STUN: &str = "stun.cloudflare.com:3478";

/// Asks a STUN server which IPv4 address our packets come from.
pub async fn public_ipv4(server: &str) -> anyhow::Result<Ipv4Addr> {
    let server_addr = tokio::net::lookup_host(server)
        .await
        .with_context(|| format!("cannot resolve {server}"))?
        .find(SocketAddr::is_ipv4)
        .with_context(|| format!("{server} has no IPv4 address"))?;
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    let transaction: [u8; 12] = rand::random();
    let request = binding_request(&transaction);
    let mut buf = [0u8; 512];
    for _ in 0..3 {
        socket.send_to(&request, server_addr).await?;
        let Ok(received) =
            tokio::time::timeout(Duration::from_secs(1), socket.recv_from(&mut buf)).await
        else {
            continue;
        };
        let (n, _) = received?;
        if let Some(IpAddr::V4(ip)) = parse_response(&buf[..n], &transaction) {
            return Ok(ip);
        }
    }
    anyhow::bail!("no answer from {server}")
}

fn binding_request(transaction: &[u8; 12]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(20);
    msg.extend_from_slice(&0x0001u16.to_be_bytes()); // Binding request
    msg.extend_from_slice(&0u16.to_be_bytes()); // no attributes
    msg.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
    msg.extend_from_slice(transaction);
    msg
}

/// Extracts the (XOR-)MAPPED-ADDRESS from a binding success response.
fn parse_response(msg: &[u8], transaction: &[u8; 12]) -> Option<IpAddr> {
    if msg.len() < 20 || msg[0..2] != [0x01, 0x01] || &msg[8..20] != transaction {
        return None;
    }
    let len = usize::from(u16::from_be_bytes([msg[2], msg[3]]));
    let mut attrs = msg.get(20..20 + len)?;
    let mut mapped = None;
    while attrs.len() >= 4 {
        let kind = u16::from_be_bytes([attrs[0], attrs[1]]);
        let alen = usize::from(u16::from_be_bytes([attrs[2], attrs[3]]));
        let value = attrs.get(4..4 + alen)?;
        match kind {
            0x0020 => return decode_address(value, true, transaction),
            0x0001 => mapped = decode_address(value, false, transaction),
            _ => {}
        }
        let padded = (alen + 3) & !3;
        attrs = attrs.get(4 + padded..).unwrap_or_default();
    }
    mapped
}

fn decode_address(value: &[u8], xor: bool, transaction: &[u8; 12]) -> Option<IpAddr> {
    let family = *value.get(1)?;
    let cookie = MAGIC_COOKIE.to_be_bytes();
    match family {
        0x01 => {
            let mut ip: [u8; 4] = value.get(4..8)?.try_into().ok()?;
            if xor {
                for (b, k) in ip.iter_mut().zip(cookie) {
                    *b ^= k;
                }
            }
            Some(IpAddr::V4(Ipv4Addr::from(ip)))
        }
        0x02 => {
            let mut ip: [u8; 16] = value.get(4..20)?.try_into().ok()?;
            if xor {
                let key: Vec<u8> = cookie.iter().chain(transaction).copied().collect();
                for (b, k) in ip.iter_mut().zip(key) {
                    *b ^= k;
                }
            }
            Some(IpAddr::V6(Ipv6Addr::from(ip)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xor_mapped_address() {
        let transaction = [7u8; 12];
        // 203.0.113.5:4242, XORed with the magic cookie.
        let ip = [203u8, 0, 113, 5];
        let cookie = MAGIC_COOKIE.to_be_bytes();
        let mut value = vec![0, 0x01];
        value.extend_from_slice(&(4242u16 ^ 0x2112).to_be_bytes());
        value.extend(ip.iter().zip(cookie).map(|(b, k)| b ^ k));
        let mut msg = vec![0x01, 0x01, 0, 12];
        msg.extend_from_slice(&cookie);
        msg.extend_from_slice(&transaction);
        msg.extend_from_slice(&[0x00, 0x20, 0, 8]);
        msg.extend_from_slice(&value);
        assert_eq!(
            parse_response(&msg, &transaction),
            Some(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 5)))
        );
        assert_eq!(parse_response(&msg, &[0u8; 12]), None);
    }
}
