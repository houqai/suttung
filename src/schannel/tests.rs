//! Use a fresh certificate scoped to one test connection. Never modify a keychain.
use super::*;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::ptr::null;

extern "C" {
    fn CFDataCreate(allocator: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CFArrayCreate(allocator: Ref, values: *const Ref, count: isize, calls: Ref) -> Ref;
    fn SecCertificateCreateWithData(allocator: Ref, data: Ref) -> Ref;
    fn SSLSetTrustedRoots(ctx: usize, roots: Ref, replace: u8) -> i32;
    static kCFTypeArrayCallBacks: u8;
}

fn frame(pipe: &mut impl Read) -> Vec<u8> {
    let mut size = [0; 4];
    pipe.read_exact(&mut size).unwrap();
    let mut data = vec![0; u32::from_be_bytes(size) as usize];
    pipe.read_exact(&mut data).unwrap();
    data
}
fn send_frame(pipe: &mut impl Write, data: &[u8]) {
    pipe.write_all(&(data.len() as u32).to_be_bytes()).unwrap();
    pipe.write_all(data).unwrap();
    pipe.flush().unwrap();
}
fn buffer(kind: u32, bytes: &mut [u8]) -> Buffer {
    Buffer { kind, data: bytes.as_mut_ptr(), len: bytes.len() as u32 }
}
fn desc(list: &mut [Buffer]) -> Desc {
    Desc { version: 0, count: list.len() as u32, buffers: list.as_mut_ptr() }
}
#[test]
fn tls_records_and_trust() {
    let mut server = Command::new("/usr/bin/python3")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/tls_server.py"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let input = server.stdin.as_mut().unwrap();
    let output = server.stdout.as_mut().unwrap();
    let cert = frame(output);
    unsafe {
        let data = Owned::new(CFDataCreate(null(), cert.as_ptr(), cert.len() as isize)).unwrap();
        let root = Owned::new(SecCertificateCreateWithData(null(), data.0)).unwrap();
        let callbacks = (&raw const kCFTypeArrayCallBacks).cast();
        let array = Owned::new(CFArrayCreate(null(), &root.0, 1, callbacks)).unwrap();
        for (i, host) in ["localhost", "wrong.invalid", "localhost"].iter().enumerate() {
            let mut client = Client::new(host, false).unwrap();
            if i > 0 { assert_eq!(SSLSetTrustedRoots(client.ssl, array.0, 1), 0) }
            assert_eq!(handshake(&mut client, true, &mut []), CONTINUE);
            send_frame(input, &client.io.output);
            let mut reply = frame(output);
            let result = handshake(&mut client, false, &mut [buffer(TOKEN, &mut reply)]);
            if i < 2 {
                assert!(result & 0x8000_0000 != 0 && !client.ready, "unexpected result {result:#x}");
                assert_eq!(handshake(&mut client, false, &mut []), result);
                continue;
            }
            assert_eq!(result, CONTINUE);
            send_frame(input, &client.io.output);
            let mut reply = frame(output);
            assert_eq!(handshake(&mut client, false, &mut [buffer(TOKEN, &mut reply)]), 0);
            let h = insert(Object::Context(Arc::new(Mutex::new(client))));
            let mut sizes = [0u32; 5];
            assert_eq!(QueryContextAttributesW(&h, 4, sizes.as_mut_ptr().cast()), 0);
            assert_eq!(sizes, [13, 16, 16384, 4, 1]);
            let mut peer = 0;
            assert_eq!(QueryContextAttributesA(&h, 0x53, &mut peer), 0);
            assert_ne!(peer, 0);
            assert_ne!(crypt32::CertFreeCertificateContext(peer as *mut _), 0);
            let mut request = *b"request";
            let mut head = [0; PREFIX];
            let mut tail = [0; TAG];
            let empty = Buffer { kind: 0, data: null_mut(), len: 0 };
            let mut list = [buffer(HEADER, &mut head), buffer(DATA, &mut request), buffer(TRAILER, &mut tail), empty];
            assert_eq!(EncryptMessage(&h, 0, &mut desc(&mut list), 0), 0);
            send_frame(input, &[&head[..], &request, &tail].concat());
            let mut answer = frame(output);
            let mut list = [buffer(DATA, &mut answer[..6]), empty, empty, empty];
            assert_eq!(DecryptMessage(&h, &mut desc(&mut list), 0, null_mut()), INCOMPLETE);
            assert_eq!(list[1].kind, MISSING);
            list = [buffer(DATA, &mut answer), empty, empty, empty];
            assert_eq!(DecryptMessage(&h, &mut desc(&mut list), 0, null_mut()), 0);
            assert_eq!(list[1].bytes(), b"reply");
            assert_eq!(list[3].kind, EXTRA);
            list = [Buffer { kind: DATA, ..list[3] }, empty, empty, empty];
            assert_eq!(DecryptMessage(&h, &mut desc(&mut list), 0, null_mut()), 0);
            assert_eq!(list[1].bytes(), b"next");
            let mut token = 1u32.to_le_bytes();
            let mut shutdown = [buffer(TOKEN, &mut token)];
            assert_eq!(ApplyControlToken(&h, &mut desc(&mut shutdown)), 0);
            let mut out = [Buffer { kind: TOKEN, ..empty }];
            assert_eq!(initialize(null(), &h, "", ALLOCATE, null_mut(), null_mut(), &mut desc(&mut out),
                null_mut(), null_mut()), 0);
            assert_eq!(out[0].bytes().first(), Some(&21));
            FreeContextBuffer(out[0].data);
            assert_eq!(DeleteSecurityContext(&h), 0);
        }
    }
    assert!(server.wait().unwrap().success());
}
