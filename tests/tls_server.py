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
CN=localhost
[extensions]
subjectAltName=DNS:localhost
basicConstraints=critical,CA:TRUE
extendedKeyUsage=serverAuth
""")
    subprocess.run(["/usr/bin/openssl", "req", "-newkey", "rsa:2048", "-nodes", "-x509",
                    "-sha256", "-days", "1", "-keyout", "key", "-out", "cert", "-config", config],
                   cwd=folder, check=True, stderr=subprocess.PIPE)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(str(path / "cert"), str(path / "key"))
    send(ssl.PEM_cert_to_DER_cert((path / "cert").read_text()))

for attempt in range(3):
    incoming, outgoing = ssl.MemoryBIO(), ssl.MemoryBIO()
    peer = context.wrap_bio(incoming, outgoing, server_side=True)
    incoming.write(receive())
    try:
        peer.do_handshake()
    except ssl.SSLWantReadError:
        send(outgoing.read())
    if attempt == 2:
        incoming.write(receive())
        peer.do_handshake()
        send(outgoing.read())
        incoming.write(receive())
        assert peer.read() == b"request"
        peer.write(b"reply")
        peer.write(b"next")
        send(outgoing.read())
