//! Checks a certificate that a program brings, with everything between it and an authority.
//! Security decides about trust. It names one problem only, but programs may choose to overlook some problems,
//! so the ones that could hide others are looked for separately.
use super::*;
use std::ptr::null;

/// What can be wrong, as in CERT_TRUST_STATUS.
pub const NOT_TIME_VALID: u32 = 1;
pub const IS_REVOKED: u32 = 4;
pub const NOT_VALID_FOR_USAGE: u32 = 0x10;
pub const UNTRUSTED_ROOT: u32 = 0x20;
pub const REVOCATION_UNKNOWN: u32 = 0x40;
pub const PARTIAL_CHAIN: u32 = 0x1_0000;
pub const OFFLINE_REVOCATION: u32 = 0x100_0000;

pub const SERVER: &str = "1.3.6.1.5.5.7.3.1";
const ANY_USAGE: &str = "2.5.29.37.0";
const USAGES: &[u8] = &[85, 29, 37];

extern "C" {
    static kCFTypeArrayCallBacks: std::ffi::c_void;
    fn CFDataCreate(allocator: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CFDateCreate(allocator: Ref, seconds: f64) -> Ref;
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFArrayCreate(allocator: Ref, values: *const Ref, count: isize, callbacks: Ref) -> Ref;
    fn SecCertificateCreateWithData(allocator: Ref, data: Ref) -> Ref;
    fn SecPolicyCreateBasicX509() -> Ref;
    fn SecPolicyCreateSSL(server: u8, hostname: Ref) -> Ref;
    fn SecTrustCreateWithCertificates(certs: Ref, policies: Ref, trust: *mut Ref) -> i32;
    fn SecTrustSetVerifyDate(trust: Ref, date: Ref) -> i32;
}

#[derive(Default)]
pub struct Wanted {
    /// Seconds since 2001, or none for now.
    pub time: Option<f64>,
    pub usages: Vec<String>,
    /// Whether a certificate needs all of the usages, or just one.
    pub needs_all: bool,
    pub revocation: bool,
    pub may_ask_network: bool,
    pub may_ask_network_for_revocation: bool,
}
pub struct Link {
    pub encoded: Vec<u8>,
    pub errors: u32,
    pub is_self_signed: bool,
}
pub struct Chain {
    /// From the certificate itself to the authority.
    pub links: Vec<Link>,
    /// With those of all links.
    pub errors: u32,
}

/// The first of the certificates is the one to check, the others may help to reach an authority.
pub fn build(certificates: &[Vec<u8>], wanted: &Wanted) -> Option<Chain> {
    let _qos = thread::fibers::host_qos();
    unsafe {
        let now = CFAbsoluteTimeGetCurrent();
        let time = wanted.time.unwrap_or(now);
        let trust = trust_of(certificates, Owned::new(SecPolicyCreateBasicX509())?, wanted)?;
        set_time(&trust, time)?;
        let mut code = trust_code(&trust)?;
        let mut links: Vec<Link> = chain(trust.0)?.into_iter().map(|encoded| {
            let is_self_signed = is_self_signed(&encoded).unwrap_or(false);
            Link { encoded, errors: 0, is_self_signed }
        }).collect();
        let last = links.len().checked_sub(1)?;

        let (mut from, mut to) = (f64::MIN, f64::MAX);
        for link in &mut links {
            let (start, end) = validity(&link.encoded)?;
            if time < start || time > end { link.errors |= NOT_TIME_VALID }
            (from, to) = (from.max(start), to.min(end));
        }
        let is_late = links.iter().any(|l| l.errors != 0);
        if is_late && from < to {
            // Look at a time when all of them were valid, or else an unknown authority would go unnoticed.
            set_time(&trust, from + (to - from) / 2.0)?;
            code = trust_code(&trust)?;
        }
        for (i, link) in links.iter_mut().enumerate() {
            let is_authority = i > 0 && i == last && link.is_self_signed;
            if !is_authority && !is_for(&link.encoded, wanted) { link.errors |= NOT_VALID_FOR_USAGE }
        }
        let mut errors = 0;
        if code != 0 {
            diagnostic(|| format!("chain error {code}"));
            if links[last].is_self_signed { links[last].errors |= UNTRUSTED_ROOT } else { errors |= PARTIAL_CHAIN }
        } else if !is_late && wanted.usages.iter().any(|u| u == SERVER) {
            // macOS has more rules for servers.
            let trust = trust_of(certificates, Owned::new(SecPolicyCreateSSL(1, null()))?, wanted)?;
            set_time(&trust, time)?;
            let code = trust_code(&trust)?;
            if code != 0 {
                diagnostic(|| format!("chain error {code} for a server"));
                links[last].errors |= UNTRUSTED_ROOT;
            }
        }
        if wanted.revocation {
            let is_trusted = errors == 0 && links.iter().all(|l| l.errors == 0);
            links[0].errors |= if is_trusted && wanted.may_ask_network_for_revocation {
                match evaluate(&trust, true)? {
                    0 => 0,
                    0x800b_010c => IS_REVOKED,
                    0x8009_2012 => REVOCATION_UNKNOWN,
                    _ => REVOCATION_UNKNOWN | OFFLINE_REVOCATION,
                }
            } else {
                REVOCATION_UNKNOWN | OFFLINE_REVOCATION
            };
        }
        errors = links.iter().fold(errors, |all, l| all | l.errors);
        Some(Chain { links, errors })
    }
}
unsafe fn trust_of(certificates: &[Vec<u8>], policy: Owned, wanted: &Wanted) -> Option<Owned> {
    let mut all = Vec::new();
    for (i, der) in certificates.iter().enumerate() {
        let data = Owned::new(CFDataCreate(null(), der.as_ptr(), der.len() as isize))?;
        match Owned::new(SecCertificateCreateWithData(null(), data.0)) {
            Some(certificate) => all.push(certificate),
            None if i == 0 => return None,
            None => {}
        }
    }
    let list: Vec<Ref> = all.iter().map(|c| c.0).collect();
    let list = Owned::new(CFArrayCreate(null(), list.as_ptr(), list.len() as isize, &raw const kCFTypeArrayCallBacks))?;
    let mut trust = null();
    if SecTrustCreateWithCertificates(list.0, policy.0, &mut trust) != 0 { return None }
    let trust = Owned::new(trust)?;
    if SecTrustSetNetworkFetchAllowed(trust.0, wanted.may_ask_network.into()) != 0 { return None }
    Some(trust)
}
unsafe fn set_time(trust: &Owned, time: f64) -> Option<()> {
    let date = Owned::new(CFDateCreate(null(), time))?;
    (SecTrustSetVerifyDate(trust.0, date.0) == 0).then_some(())
}
fn is_self_signed(certificate: &[u8]) -> Option<bool> {
    let fields = crate::wintrust::fields(certificate)?;
    Some(fields.get(2)?.all == fields.get(4)?.all)
}
fn validity(certificate: &[u8]) -> Option<(f64, f64)> {
    let fields = crate::wintrust::fields(certificate)?;
    let times = crate::wintrust::items(fields.get(3)?.body)?;
    Some((crypt32::time(times.first()?)?, crypt32::time(times.get(1)?)?))
}
/// Whether a server with this name or address may use the certificate (RFC 6125).
pub fn is_for_host(certificate: &[u8], host: &str) -> bool {
    use crate::wintrust::{fields, item, items};
    const OTHER_NAMES: &[u8] = &[85, 29, 17];
    const COMMON_NAME: &[u8] = &[85, 4, 3];
    const DNS: u8 = 0x82;
    const ADDRESS: u8 = 0x87;
    let host = host.strip_suffix('.').unwrap_or(host);
    let address = match host.trim_start_matches('[').trim_end_matches(']').parse() {
        Ok(std::net::IpAddr::V4(a)) => Some(a.octets().to_vec()),
        Ok(std::net::IpAddr::V6(a)) => Some(a.octets().to_vec()),
        Err(_) => None,
    };
    let Some(found) = revocation::extension(certificate, OTHER_NAMES) else { return false };
    if let Some(value) = found {
        let Some(names) = item(value).and_then(|i| items(i.body)) else { return false };
        return names.iter().any(|n| match &address {
            Some(address) => n.tag == ADDRESS && n.body == address,
            None => n.tag == DNS && matches_host(n.body, host),
        });
    }
    // Only old certificates name the server in the subject.
    let subject = (|| {
        let fields = fields(certificate)?;
        items(fields.get(4)?.body)?.iter().rev().find_map(|set| {
            let parts = items(item(set.body)?.body)?;
            (parts.first()?.body == COMMON_NAME).then(|| parts.get(1).map(|p| p.body)).flatten()
        })
    })();
    address.is_none() && subject.is_some_and(|name| matches_host(name, host))
}
/// A star stands for the whole first part of a name, and nothing else.
fn matches_host(name: &[u8], host: &str) -> bool {
    let host = host.as_bytes();
    if host.is_empty() { return false }
    let Some(rest) = name.strip_prefix(b"*") else { return name.eq_ignore_ascii_case(host) };
    let dots = rest.iter().filter(|b| **b == b'.').count();
    let Some(at) = host.iter().position(|b| *b == b'.') else { return false };
    rest.starts_with(b".") && dots >= 2 && at > 0 && host[at..].eq_ignore_ascii_case(rest)
}
/// Whether a certificate allows one usage.
pub fn allows(certificate: &[u8], usage: &str) -> bool {
    is_for(certificate, &Wanted { usages: vec![usage.into()], ..Wanted::default() })
}
/// A certificate that names no usages is good for all.
fn is_for(certificate: &[u8], wanted: &Wanted) -> bool {
    use crate::wintrust::{item, items};
    if wanted.usages.is_empty() { return true }
    let Some(found) = revocation::extension(certificate, USAGES) else { return false };
    let Some(value) = found else { return true };
    let Some(list) = item(value).and_then(|i| items(i.body)) else { return false };
    let names: Vec<String> = list.iter().map(|i| crypt32::dotted(i.body)).collect();
    let has = |usage: &String| names.iter().any(|n| n == usage || n == ANY_USAGE);
    if wanted.needs_all { wanted.usages.iter().all(has) } else { wanted.usages.iter().any(has) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn hosts() {
        for (name, host, fits) in [
            ("a.test", "A.test", true), ("a.test", "b.a.test", false), ("*.a.test", "b.a.test", true),
            ("*.a.test", "a.test", false), ("*.a.test", "c.b.a.test", false), ("*.test", "a.test", false),
            ("b*.a.test", "bc.a.test", false), ("*", "a", false), ("*.a.test", ".a.test", false), ("", "", false),
            ("a.test\0.b.test", "a.test", false),
        ] {
            assert_eq!(matches_host(name.as_bytes(), host), fits, "{name} {host}");
        }
    }

    #[test]
    fn unknown_authority() {
        let folder = std::env::temp_dir().join(format!("suttung-chain-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let run = |line: &str| {
            let done = Command::new("/usr/bin/openssl").args(line.split(' ')).current_dir(&folder).output().unwrap();
            assert!(done.status.success(), "{line}: {}", String::from_utf8_lossy(&done.stderr));
        };
        // The name is new each time, because macOS remembers authorities that it has seen.
        let name = format!("Suttung {} {:?}", std::process::id(), std::time::SystemTime::now());
        let name: String = name.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        std::fs::write(folder.join("c"), format!("[req]\ndistinguished_name=dn\nprompt=no\n[dn]\nCN={name}\n\
            [ca]\nbasicConstraints=critical,CA:TRUE\n[leaf]\nextendedKeyUsage=serverAuth\n")).unwrap();
        std::fs::write(folder.join("server"), "[req]\ndistinguished_name=dn\nprompt=no\n[dn]\nCN=a.test\n").unwrap();
        run("req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 30 -config c -extensions ca");
        run("req -newkey rsa:2048 -nodes -keyout a.key -out a.csr -config server");
        run("x509 -req -in a.csr -CA ca.pem -CAkey ca.key -set_serial 5 -days 10 -out a.pem -extfile c -extensions leaf");
        run("x509 -in ca.pem -outform DER -out ca.der");
        run("x509 -in a.pem -outform DER -out a.der");
        let read = |name: &str| std::fs::read(folder.join(name)).unwrap();
        let (authority, leaf) = (read("ca.der"), read("a.der"));
        std::fs::remove_dir_all(&folder).unwrap();

        let wanted = |usage: &str, days: f64| Wanted {
            time: Some(unsafe { CFAbsoluteTimeGetCurrent() } + days * 86400.0),
            usages: vec![usage.into()],
            needs_all: false,
            revocation: false,
            may_ask_network: false,
            may_ask_network_for_revocation: false,
        };
        // This comes first for the same reason.
        assert_eq!(build(&[leaf.clone()], &wanted(SERVER, 0.0)).unwrap().errors, PARTIAL_CHAIN);
        let both = [leaf, authority];
        let found = build(&both, &wanted(SERVER, 0.0)).unwrap();
        assert_eq!((found.links.len(), found.errors), (2, UNTRUSTED_ROOT));
        assert_eq!((found.links[0].errors, found.links[1].is_self_signed), (0, true));
        // Being too old does not hide that nobody knows the authority.
        assert_eq!(build(&both, &wanted(SERVER, 20.0)).unwrap().errors, UNTRUSTED_ROOT | NOT_TIME_VALID);
        let mail = build(&both, &wanted("1.3.6.1.5.5.7.3.4", 0.0)).unwrap();
        assert_eq!(mail.errors, UNTRUSTED_ROOT | NOT_VALID_FOR_USAGE);
    }
}
