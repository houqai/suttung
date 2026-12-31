//! Lists of revoked certificates (CRL, RFC 5280). macOS asks OCSP servers only, so certificates that name just a
//! list, such as those of Let's Encrypt, would never count as checked. This runs after macOS trusts the chain.
//! A list counts only if the issuer of the certificate signed it, it is current, and it covers the certificate.
use super::*;
use crate::wintrust::{fields, item, items, seconds, signed_by, Item};
use std::time::{SystemTime, UNIX_EPOCH};

const REVOKED: u32 = 0x800b_010c;
const NO_CHECK: u32 = 0x8009_2012;
const OFFLINE: u32 = 0x8009_0353;

const KEY_USAGE: &[u8] = &[85, 29, 15];
const REASON: &[u8] = &[85, 29, 21];
const LIST_SCOPE: &[u8] = &[85, 29, 28];
const LIST_PLACES: &[u8] = &[85, 29, 31];

const TRUE_TAG: u8 = 1;
const INTEGER: u8 = 2;
const BITS: u8 = 3;
const UTC_TIME: u8 = 0x17;
const GENERALIZED_TIME: u8 = 0x18;
const SEQUENCE: u8 = 0x30;
const PLACE_0: u8 = 0xa0;
const PLACE_3: u8 = 0xa3;
const URL: u8 = 0x86;

struct Extension<'a> {
    name: &'a [u8],
    is_critical: bool,
    value: &'a [u8],
}
fn extensions(list: &[u8]) -> Option<Vec<Extension<'_>>> {
    items(list)?.iter().map(|e| {
        let parts = items(e.body)?;
        let is_critical = parts.iter().any(|p| p.tag == TRUE_TAG && p.body != [0]);
        Some(Extension { name: parts.first()?.body, is_critical, value: parts.last()?.body })
    }).collect()
}
/// The value of an extension of a certificate. None inside if it has none.
pub(super) fn extension<'a>(certificate: &'a [u8], name: &[u8]) -> Option<Option<&'a [u8]>> {
    let fields = fields(certificate)?;
    let Some(all) = fields.iter().find(|f| f.tag == PLACE_3) else { return Some(None) };
    Some(extensions(item(all.body)?.body)?.iter().find(|e| e.name == name).map(|e| e.value))
}
/// The addresses in a DistributionPointName.
fn addresses(place: &[u8]) -> Option<Vec<&[u8]>> {
    let full = item(place)?;
    if full.tag != PLACE_0 { return Some(vec![]) }
    Some(items(full.body)?.iter().filter(|n| n.tag == URL).map(|n| n.body).collect())
}
/// Where the lists for a certificate are. Those for some reasons only, or from others, are left out.
fn places(certificate: &[u8]) -> Option<Vec<String>> {
    let Some(value) = extension(certificate, LIST_PLACES)? else { return Some(vec![]) };
    let mut found = vec![];
    for point in items(item(value)?.body)? {
        if let [place] = &items(point.body)?[..] {
            if place.tag == PLACE_0 { found.extend(addresses(place.body)?) }
        }
    }
    let texts = found.into_iter().filter_map(|a| std::str::from_utf8(a).ok());
    Some(texts.filter(|a| a.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://"))).map(String::from).collect())
}
fn time(i: &Item) -> Option<f64> {
    match i.tag {
        GENERALIZED_TIME => seconds(i.body),
        UTC_TIME => {
            // Years from 50 on are those of the last century.
            let century: &[u8] = if *i.body.first()? >= b'5' { b"19" } else { b"20" };
            seconds(&[century, i.body].concat())
        }
        _ => None,
    }
}
/// Whether a list is about this certificate, by its extension for that.
fn covers(scope: &[u8], url: &str, is_authority: bool) -> Option<bool> {
    let mut covers = true;
    for part in items(item(scope)?.body)? {
        covers &= match part.tag {
            PLACE_0 => addresses(part.body)?.contains(&url.as_bytes()),
            0x81 => !is_authority || part.body == [0],
            0x82 => is_authority || part.body == [0],
            // For some reasons only, with certificates of others, or for attributes.
            0x84 | 0x85 => part.body == [0],
            _ => false,
        };
    }
    Some(covers)
}
/// Whether the certificate is in the list, and when there will be a new list. None if the list proves nothing.
fn look_up(list: &[u8], certificate: &[u8], issuer: &[u8], url: &str, is_authority: bool, now: f64)
    -> Option<(bool, f64)> {
    let parts = items(item(list)?.body)?;
    let [content, algorithm, signature] = &parts[..] else { return None };
    let mut rest = items(content.body)?.into_iter().peekable();
    rest.next_if(|i| i.tag == INTEGER);
    let (inner, from) = (rest.next()?, rest.next()?);
    let known = fields(certificate)?;
    if inner.all != algorithm.all || from.all != known.get(2)?.all { return None }
    let (start, end) = (time(&rest.next()?)?, time(&rest.next()?)?);
    if !(start <= now && now < end) { return None }
    if let Some(usage) = extension(issuer, KEY_USAGE)? {
        const SIGNS_LISTS: u8 = 2;
        if item(usage)?.body.get(1)? & SIGNS_LISTS == 0 { return None }
    }
    let (&0, signature) = signature.body.split_first().filter(|_| signature.tag == BITS)? else { return None };
    if !signed_by(issuer, item(algorithm.body)?.body, content.all, signature) { return None }

    let entries = rest.next_if(|i| i.tag == SEQUENCE).map_or(&[][..], |i| i.body);
    if let Some(all) = rest.next_if(|i| i.tag == PLACE_0) {
        for e in extensions(item(all.body)?.body)? {
            if e.name == LIST_SCOPE {
                if !covers(e.value, url, is_authority)? { return None }
            } else if e.is_critical {
                return None;
            }
        }
    }
    if rest.next().is_some() { return None }
    let serial = known.first()?.body;
    let mut at = entries;
    let mut is_revoked = false;
    while !at.is_empty() {
        let entry = item(at)?;
        at = &at[entry.all.len()..];
        let parts = items(entry.body)?;
        if let Some(more) = parts.get(2) {
            // Such an entry may mean something else than it seems to.
            if extensions(more.body)?.iter().any(|e| e.is_critical && e.name != REASON) { return None }
        }
        is_revoked |= parts.first()?.body == serial;
    }
    Some((is_revoked, end))
}

/// Lists that were good, until there are new ones.
static LISTS: LazyLock<Mutex<HashMap<String, (f64, Arc<Vec<u8>>)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn check_one(certificate: &[u8], issuer: &[u8], is_authority: bool, now: f64) -> u32 {
    const KEPT: usize = 32;
    let places = places(certificate).unwrap_or_default();
    let mut result = NO_CHECK;
    for url in &places {
        let kept = LISTS.lock().unwrap().get(url).filter(|(end, _)| now < *end).map(|(_, list)| list.clone());
        let list = match kept {
            Some(list) => list,
            None => match crate::net::http::download(url) {
                Some(list) => Arc::new(list),
                None => { result = OFFLINE; continue }
            },
        };
        if let Some((is_revoked, end)) = look_up(&list, certificate, issuer, url, is_authority, now) {
            let mut lists = LISTS.lock().unwrap();
            if lists.len() >= KEPT { lists.clear() }
            lists.insert(url.clone(), (end, list));
            return if is_revoked { REVOKED } else { 0 };
        }
    }
    result
}
/// Checks a chain that starts with the certificate of the server and ends with an authority that macOS trusts.
pub(super) fn check(chain: &[Vec<u8>]) -> u32 {
    if chain.len() < 2 { return NO_CHECK }
    let since_1970 = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    let now = since_1970 - 978_307_200.0;
    let results = chain.windows(2).enumerate().map(|(i, pair)| check_one(&pair[0], &pair[1], i > 0, now));
    results.into_iter().find(|r| *r != 0).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    const URL: &str = "http://lists.invalid/a.crl";
    const SETTINGS: &str = "[req]\ndistinguished_name=dn\nprompt=no\n[dn]\nCN=Test\n\
        [ca]\ndefault_ca=a\n[a]\ndatabase=index\ncrlnumber=number\ndefault_md=sha256\ndefault_crl_days=1\n\
        [authority]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign,cRLSign\n\
        [no_lists]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\n\
        [server]\ncrlDistributionPoints=URI:http://lists.invalid/a.crl\n\
        [here]\nissuingDistributionPoint=critical,@scope\n[scope]\nfullname=URI:http://lists.invalid/a.crl\nonlyuser=TRUE\n\
        [elsewhere]\nissuingDistributionPoint=critical,@other\n[other]\nfullname=URI:http://lists.invalid/b.crl\n\
        [delta]\n2.5.29.27=critical,DER:020101\n";

    #[test]
    fn lists() {
        let folder = std::env::temp_dir().join(format!("suttung-lists-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let run = |line: &str| {
            let out = Command::new("/usr/bin/openssl").args(line.split(' ')).current_dir(&folder).output().unwrap();
            assert!(out.status.success(), "{line}: {}", String::from_utf8_lossy(&out.stderr));
        };
        let read = |name: &str| std::fs::read(folder.join(name)).unwrap();
        std::fs::write(folder.join("cnf"), SETTINGS).unwrap();
        std::fs::write(folder.join("number"), "01\n").unwrap();
        std::fs::write(folder.join("index"), "").unwrap();
        for (name, kind) in [("ca", "authority"), ("other", "authority"), ("weak", "no_lists")] {
            run(&format!("req -x509 -newkey rsa:2048 -nodes -keyout {name}.key -out {name}.pem -config cnf \
                -extensions {kind}"));
            run(&format!("x509 -in {name}.pem -outform der -out {name}.der"));
        }
        run("req -new -newkey rsa:2048 -nodes -keyout s.key -out s.csr -config cnf");
        run("x509 -req -in s.csr -CA ca.pem -CAkey ca.key -set_serial 4660 -extfile cnf -extensions server -out s.pem");
        run("x509 -in s.pem -outform der -out s.der");
        let list = |by: &str, more: &str| {
            run(&format!("ca -config cnf -gencrl -keyfile {by}.key -cert {by}.pem -out l.pem{more}"));
            run("crl -in l.pem -outform der -out l.der");
            read("l.der")
        };
        let (server, issuer) = (read("s.der"), read("ca.der"));
        assert_eq!(places(&server).unwrap(), [URL]);
        assert_eq!(places(&issuer).unwrap(), [""; 0]);
        let good = list("ca", "");
        let now = time(&items(items(item(&good).unwrap().body).unwrap()[0].body).unwrap()[3]).unwrap() + 60.0;
        let see = |list: &[u8], is_authority: bool, now: f64| {
            look_up(list, &server, &issuer, URL, is_authority, now).map(|(is_revoked, _)| is_revoked)
        };
        assert_eq!(see(&good, false, now), Some(false));
        // Too old, not yet there, changed, and cut off.
        assert_eq!(see(&good, false, now + 90_000.0), None);
        assert_eq!(see(&good, false, now - 90_000.0), None);
        let mut changed = good.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert_eq!(see(&changed, false, now), None);
        assert_eq!(see(&good[..good.len() - 1], false, now), None);
        // The same name with another key, and an authority that may not sign lists.
        assert_eq!(see(&list("other", ""), false, now), None);
        let weak = list("weak", "");
        assert!(look_up(&weak, &server, &read("weak.der"), URL, false, now).is_none());
        // For servers only, for another address, and only the changes to another list.
        let here = list("ca", " -crlexts here");
        assert_eq!((see(&here, false, now), see(&here, true, now)), (Some(false), None));
        assert_eq!(see(&list("ca", " -crlexts elsewhere"), false, now), None);
        assert_eq!(see(&list("ca", " -crlexts delta"), false, now), None);

        std::fs::write(folder.join("index"), "R\t401231235959Z\t250101000000Z\t1234\tunknown\t/CN=Test\n").unwrap();
        assert_eq!(see(&list("ca", ""), false, now), Some(true));
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(check(&[server]), NO_CHECK);
    }

    /// Needs the network: cargo test real_lists -- --ignored
    #[test]
    #[ignore]
    fn real_lists() {
        for (host, wanted) in [("letsencrypt.org", 0), ("www.digicert.com", 0)] {
            let script = format!("/usr/bin/openssl s_client -connect {host}:443 -servername {host} -showcerts \
                </dev/null 2>/dev/null");
            let text = String::from_utf8(Command::new("sh").args(["-c", &script]).output().unwrap().stdout).unwrap();
            unsafe {
                let list = Owned::new(CFArrayCreateMutable(std::ptr::null(), 0, &raw const kCFTypeArrayCallBacks)).unwrap();
                for part in text.split("-----BEGIN CERTIFICATE-----").skip(1) {
                    let base64 = part.split("-----END").next().unwrap().replace('\n', "");
                    let data = Command::new("sh").args(["-c", &format!("echo {base64} | base64 -D")]).output().unwrap().stdout;
                    let data = Owned::new(CFDataCreate(std::ptr::null(), data.as_ptr(), data.len() as isize)).unwrap();
                    let cert = Owned::new(SecCertificateCreateWithData(std::ptr::null(), data.0)).unwrap();
                    CFArrayAppendValue(list.0, cert.0);
                }
                let name = std::ffi::CString::new(host).unwrap();
                let name = Owned::new(CFStringCreateWithCString(std::ptr::null(), name.as_ptr(), 0x0800_0100)).unwrap();
                let policy = Owned::new(SecPolicyCreateSSL(1, name.0)).unwrap();
                let mut trust = std::ptr::null();
                assert_eq!(SecTrustCreateWithCertificates(list.0, policy.0, &mut trust), 0);
                let trust = Owned::new(trust).unwrap();
                assert_eq!(evaluate(&trust, true), Some(wanted), "{host}");
                println!("{host}: lists alone {:#x}", check(&chain(trust.0).unwrap()));
            }
        }
    }
    extern "C" {
        fn CFArrayCreateMutable(allocator: Ref, capacity: isize, callbacks: Ref) -> Ref;
        fn CFDataCreate(allocator: Ref, bytes: *const u8, len: isize) -> Ref;
        fn CFStringCreateWithCString(allocator: Ref, text: *const i8, encoding: u32) -> Ref;
        fn SecCertificateCreateWithData(allocator: Ref, data: Ref) -> Ref;
        fn SecPolicyCreateSSL(server: u8, host: Ref) -> Ref;
        fn SecTrustCreateWithCertificates(list: Ref, policies: Ref, trust: *mut Ref) -> i32;
        static kCFTypeArrayCallBacks: std::ffi::c_void;
    }
}
