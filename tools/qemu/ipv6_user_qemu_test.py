"""Boot a copy of a normal PC disk and fetch a file from the host over IPv6."""

import argparse
from http.server import BaseHTTPRequestHandler, HTTPServer
import os
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import threading
import time

from qemu_regression import _free_port, _mcopy, _password_file, _read_until, _stop_process
from std.check import connect, wait_serial, PASSWORD


class Host(HTTPServer):
    address_family = socket.AF_INET6


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != '/probe' or self.headers.get('Host') != f'[fd42:6::2]:{self.server.server_port}':
            self.send_error(400)
            return
        self.send_response(200)
        self.send_header('Content-Length', str(len(self.server.payload)))
        self.end_headers()
        self.wfile.write(self.server.payload)


def run(directory, source, host, network):
    disk = directory / 'disk.img'
    shutil.copyfile(source, disk)
    _mcopy(disk, str(_password_file(directory, PASSWORD)), '::/MantOS/conf/password.yml')
    serial = directory / 'serial.log'
    port = _free_port()
    command = [
        'qemu-system-x86_64', '-display', 'none', '-monitor', 'none', '-no-shutdown',
        '-serial', f'file:{serial}', '-drive', f'file={disk},format=raw',
        '-netdev', f'{network},hostfwd=tcp:127.0.0.1:{port}-:23', '-device', 'e1000,netdev=net0',
    ]
    process = subprocess.Popen(command)
    try:
        wait_serial(serial, process, b'telnetd: listening')
        wait_serial(serial, process, b'DHCP: lease acquired')
        with connect(port) as client:
            def shell(text):
                client.sendall(text.encode() + b'\r\n')
                output = _read_until(client, b'msh> ')
                print(output.decode(errors='replace'), flush=True)
                return output

            ping4 = shell('ping -c 1 10.0.2.2')
            deadline = time.monotonic() + 12
            while True:
                addresses = shell('ip')
                if b'IPv6: fd42:6:' in addresses or time.monotonic() >= deadline:
                    break
                time.sleep(0.5)
            ping = shell('ping -c 1 fd42:6::2')
            body = shell(f'fetch http://[fd42:6::2]:{host.server_port}/probe')
            assert b'IPv4: 10.0.2.15' in addresses and b'IPv6: fd42:6:' in addresses
            assert b'1 received' in ping4 and b'1 received' in ping
            assert host.payload in body
    except Exception:
        if serial.exists():
            print(serial.read_bytes()[-1100:])
        raise
    finally:
        _stop_process(process)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--network', required=True, help='QEMU user network from the Makefile')
    parser.add_argument('--disk', type=Path, default=Path('mantoshdd.img'))
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder, Host(('::1', 0), Handler) as server:
        server.payload = os.urandom(16).hex().encode()
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            run(Path(folder), args.disk, server, args.network)
        finally:
            server.shutdown()
            thread.join()
    print('PASS: QEMU user networking to the IPv6 host')
