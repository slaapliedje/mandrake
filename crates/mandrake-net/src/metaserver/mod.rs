use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub mod client;
pub mod crypto;
pub mod wire;

pub fn is_private_or_special_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_or_special_ipv4(v4),
        IpAddr::V6(v6) => is_private_or_special_ipv6(v6),
    }
}

fn is_private_or_special_ipv4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    v4.is_loopback()
        || v4.is_unspecified()
        || v4.is_link_local()
        || v4.is_private()
        || v4.is_broadcast()
        || v4.is_multicast()
        || a == 0
        || (a == 100 && (b & 0xc0) == 64)
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 0 && c == 2)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (b & 0xfe) == 18)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || a >= 240
}

fn is_private_or_special_ipv6(v6: Ipv6Addr) -> bool {
    let seg = v6.segments();
    let is_ipv4_compat = seg[0..6] == [0, 0, 0, 0, 0, 0];
    let is_ipv4_mapped = seg[0..6] == [0, 0, 0, 0, 0, 0xffff];
    let is_ipv4_translated = seg[0..6] == [0, 0, 0, 0, 0xffff, 0];
    let is_discard = seg[0..4] == [0x0100, 0, 0, 0];
    let is_nat64_well_known = seg[0..6] == [0x0064, 0xff9b, 0, 0, 0, 0];
    let is_nat64_local = seg[0..3] == [0x0064, 0xff9b, 0x0001];
    let is_teredo = seg[0] == 0x2001 && seg[1] == 0x0000;
    let is_benchmarking = seg[0] == 0x2001 && seg[1] == 0x0002 && seg[2] == 0x0000;
    let is_documentation = seg[0] == 0x2001 && seg[1] == 0x0db8;
    let is_6to4 = seg[0] == 0x2002;
    let is_unique_local = (seg[0] & 0xfe00) == 0xfc00;
    let is_link_local = (seg[0] & 0xffc0) == 0xfe80;
    let is_site_local = (seg[0] & 0xffc0) == 0xfec0;

    v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        || is_ipv4_compat
        || is_ipv4_mapped
        || is_ipv4_translated
        || is_discard
        || is_nat64_well_known
        || is_nat64_local
        || is_teredo
        || is_benchmarking
        || is_documentation
        || is_6to4
        || is_unique_local
        || is_link_local
        || is_site_local
}
