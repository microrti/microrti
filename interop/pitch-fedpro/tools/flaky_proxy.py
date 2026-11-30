#!/usr/bin/env python3
"""TCP relay that cuts every open connection once, some seconds after the first one was accepted.

Used to watch a Federate Protocol client resume its session (12.13.4.4):

    flaky_proxy.py <listen-port> <target-host:port> <seconds-before-cut>

The relay keeps listening after the cut, so the client can reconnect through it.
"""
import socket
import struct
import sys
import threading
import time

listen_port = int(sys.argv[1])
target_host, target_port = sys.argv[2].rsplit(":", 1)
cut_after = float(sys.argv[3])

connections = []
lock = threading.Lock()
first_accept = None


def pump(source, sink):
    try:
        while True:
            data = source.recv(65536)
            if not data:
                break
            sink.sendall(data)
    except OSError:
        pass
    for end in (source, sink):
        try:
            end.close()
        except OSError:
            pass


def cutter():
    while first_accept is None:
        time.sleep(0.05)
    time.sleep(cut_after)
    with lock:
        victims = list(connections)
        connections.clear()
    for end in victims:
        try:
            # An abortive close (RST), as after a network failure.
            end.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack("ii", 1, 0))
            end.close()
        except OSError:
            pass
    print(f"flaky-proxy: cut {len(victims) // 2} connection(s)", file=sys.stderr, flush=True)


server = socket.socket()
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(("127.0.0.1", listen_port))
server.listen()
threading.Thread(target=cutter, daemon=True).start()
print(f"flaky-proxy: 127.0.0.1:{listen_port} -> {target_host}:{target_port}", file=sys.stderr, flush=True)
while True:
    client, _ = server.accept()
    upstream = socket.create_connection((target_host, int(target_port)))
    with lock:
        connections.extend([client, upstream])
    if first_accept is None:
        first_accept = time.monotonic()
    print("flaky-proxy: connection accepted", file=sys.stderr, flush=True)
    threading.Thread(target=pump, args=(client, upstream), daemon=True).start()
    threading.Thread(target=pump, args=(upstream, client), daemon=True).start()
