#!/usr/bin/env python3
"""Create short-lived throwaway certificates for focused HTTPS tests."""

from pathlib import Path
import ssl
import subprocess


def make_certificates(directory: Path) -> tuple[Path, Path, Path]:
    ca_key = directory / "ca-key.pem"
    ca_cert = directory / "ca-cert.pem"
    server_key = directory / "server-key.pem"
    server_csr = directory / "server.csr"
    server_cert = directory / "server-cert.pem"
    extensions = directory / "server.ext"
    extensions.write_text(
        "basicConstraints=critical,CA:FALSE\n"
        "keyUsage=critical,digitalSignature,keyEncipherment\n"
        "extendedKeyUsage=serverAuth\n"
        "subjectAltName=IP:127.0.0.1,IP:10.0.2.2\n"
    )
    commands = [
        ["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
         "-nodes", "-days", "1", "-subj", "/CN=MantOS HTTPS Test CA",
         "-keyout", str(ca_key), "-out", str(ca_cert)],
        ["openssl", "req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
         "-nodes", "-subj", "/CN=127.0.0.1", "-keyout", str(server_key), "-out", str(server_csr)],
        ["openssl", "x509", "-req", "-days", "1", "-in", str(server_csr),
         "-CA", str(ca_cert), "-CAkey", str(ca_key), "-CAcreateserial",
         "-extfile", str(extensions), "-out", str(server_cert)],
    ]
    for command in commands:
        subprocess.run(command, check=True, capture_output=True)
    root_der = directory / "root.der"
    root_der.write_bytes(ssl.PEM_cert_to_DER_cert(ca_cert.read_text()))
    return root_der, server_cert, server_key
