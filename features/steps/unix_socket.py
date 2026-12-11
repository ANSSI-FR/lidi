"""Steps for file_receive feature tests (lidi-receive → lidi-file-receive edge cases)."""

import os
import socket
import threading
import time

from behave import given, when, then, use_step_matcher

from features.steps.lidi import start_diode

use_step_matcher("parse")

def try_remove(path):
    try:
        os.remove(path)
    except FileNotFoundError:
        pass

class UnixSocketClient:
    def __init__(self, path: str):
        self._sock = socket.socket(socket.AddressFamily.AF_UNIX, socket.SOCK_STREAM)
        self._sock.connect(path)

    def send(self, data: bytes):
        self._sock.sendall(data)

    def close(self):
        try:
            self._sock.close()
        except OSError:
            pass


class UnixSocketServer:
    def __init__(self, bind_path: str):
        try:
            os.remove(bind_path)
        except FileNotFoundError:
            pass
        self.data = ""
        self._stop = threading.Event()
        self._sock = socket.socket(socket.AddressFamily.AF_UNIX, socket.SOCK_STREAM)
        self._sock.bind(bind_path)
        self._sock.listen(5)
        self._thread = threading.Thread(target=self._recv_loop, daemon=True)

    def start(self):
        self._thread.start()

    def stop(self):
        if not self._stop.is_set():
            self._stop.set()
            self._thread.join(timeout=2)
            try:
                self._sock.close()
            except OSError:
                pass

    def _recv_loop(self):
        client, _ = self._sock.accept()
        client.settimeout(0.05)
        while not self._stop.is_set():
            try:
                data = client.recv(65536)
                self.data += data.decode('utf-8')
            except socket.timeout:
                continue
            except OSError:
                break


@given('lidi is started with unix sockets')
def step_start_lidi_unix_socket(context):
    context.receive_unix_socket = os.path.join(context.tmp_dir, "lidi_to_server.sock")
    context.send_unix_socket = os.path.join(context.tmp_dir, "client_to_lidi.sock")
    context.tcp_send_flush = True
    context.tcp_flush = True
    start_diode(context, with_file=False)


@given('unix socket server is started')
def step_start_unix_socket_server(context):
    context.unix_server = UnixSocketServer(os.path.join(context.tmp_dir, "lidi_to_server.sock"))
    context.unix_server.start()
    context.add_cleanup(context.unix_server.stop)


@when('unix socket client connects to lidi')
def step_unix_socket_client_connect(context):
    context.unix_client = UnixSocketClient(context.send_unix_socket)
    context.add_cleanup(context.unix_client.close)


@when('unix socket client sends "{data}"')
def step_unix_socket_client_send(context, data: str):
    context.unix_client.send(data.encode('utf-8'))


@then('unix socket server receives "{data}" in {seconds} seconds')
def step_unix_socket_server_receive(context, data: str, seconds: str):
    start = time.monotonic()
    while time.monotonic() - start < float(seconds) :
        if context.unix_server.data == data:
            return
        time.sleep(0.01)

    raise AssertionError(f'"{data}" not received (received "{context.unix_server.data}")')


