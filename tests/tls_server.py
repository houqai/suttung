"""A local TLS peer for the Schannel test. Only framed bytes cross the pipes."""
import pathlib
import ssl
import struct
import subprocess
import sys
import tempfile


def send(data):
    sys.stdout.buffer.write(struct.pack(">I", len(data)) + data)
    sys.stdout.buffer.flush()


def receive():
    size, = struct.unpack(">I", sys.stdin.buffer.read(4))
    return sys.stdin.buffer.read(size)


with tempfile.TemporaryDirectory() as folder:
    path = pathlib.Path(folder)
    config = path / "test.cnf"
    config.write_text("""[req]
distinguished_name=dn
prompt=no
x509_extensions=extensions
[dn]
CN=Ephemeral test authority
[extensions]
basicConstraints=critical,CA:TRUE
keyUsage=critical,keyCertSign,cRLSign
[server]
subjectAltName=DNS:localhost
basicConstraints=critical,CA:FALSE
extendedKeyUsage=serverAuth
""")
    subprocess.run(["/usr/bin/openssl", "req", "-newkey", "rsa:2048", "-nodes", "-x509",
                    "-sha256", "-days", "1", "-keyout", "ca.key", "-out", "ca", "-config", config],
                   cwd=folder, check=True, stderr=subprocess.PIPE)
    subprocess.run(["/usr/bin/openssl", "req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=localhost",
                    "-keyout", "key", "-out", "csr", "-config", config],
                   cwd=folder, check=True, stderr=subprocess.PIPE)
    subprocess.run(["/usr/bin/openssl", "x509", "-req", "-in", "csr", "-CA", "ca", "-CAkey", "ca.key",
                    "-set_serial", "2", "-sha256", "-days", "1", "-extfile", config,
                    "-extensions", "server", "-out", "cert"],
                   cwd=folder, check=True, stderr=subprocess.PIPE)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    modern = sys.argv[1] == "13"
    if modern:
        context.minimum_version = ssl.TLSVersion.TLSv1_3
        context.num_tickets = 0
    else:
        context.maximum_version = ssl.TLSVersion.TLSv1_2
    context.load_cert_chain(str(path / "cert"), str(path / "key"))
    send(ssl.PEM_cert_to_DER_cert((path / "ca").read_text()))

for attempt in range(4):
    incoming, outgoing = ssl.MemoryBIO(), ssl.MemoryBIO()
    peer = context.wrap_bio(incoming, outgoing, server_side=True)
    incoming.write(receive())
    try:
        peer.do_handshake()
    except ssl.SSLWantReadError:
        send(outgoing.read())
    if attempt == 3 or (attempt == 2 and sys.argv[2] == "transport"):
        incoming.write(receive())
        peer.do_handshake()
        assert peer.version() == ("TLSv1.3" if modern else "TLSv1.2")
        send(outgoing.read())
        if attempt == 2:
            continue
        incoming.write(receive())
        assert peer.read() == b"request"
        peer.write(b"reply")
        peer.write(b"next")
        send(outgoing.read())
