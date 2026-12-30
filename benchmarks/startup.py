import base64
import contextlib
import hashlib
import http.client
import io
import json
import socket
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from render import MODES, skin

STEVE = "31f477eb1a7beee631c2ca64d06f8f68fa93a3386d04452ab27f43acdf1b60cb"
BASELINE = {
    220: "1538a7aa6b085210e482802ebb93ec621160ff3821b31724345ec888236991c9",
    20: "d3c4d289153c75b6fb1e73fe337029d908dee964746e0932a7a1fea695cf399d",
}
LIMITS = [
    "--user",
    "10001:10001",
    "--read-only",
    "--cap-drop=ALL",
    "--security-opt=no-new-privileges",
    "--tmpfs",
    "/tmp",
    "--tmpfs",
    "/nmsr/cache:uid=10001,gid=10001,mode=0700",
]


def docker(*args):
    return subprocess.check_output(["docker", *args], timeout=30)


@contextlib.contextmanager
def service(image, network, *args):
    container = (
        docker("create", "--network", network, *LIMITS, *args, image).decode().strip()
    )
    try:
        start = time.monotonic()
        docker("start", container)
        yield container, start
    except Exception:
        print(docker("logs", container).decode()[-3000:], file=sys.stderr)
        raise
    finally:
        docker("rm", "-f", container)


def listening(container):
    with subprocess.Popen(
        ["docker", "logs", "-f", container], stdout=subprocess.PIPE
    ) as logs:
        try:
            ready = threading.Event()

            def watch():
                for line in logs.stdout:
                    if b"Listening on" in line:
                        ready.set()
                        return

            threading.Thread(target=watch, daemon=True).start()
            assert ready.wait(5), "listener did not start"
        finally:
            logs.terminate()


def offline(image):
    probe = (
        docker(
            "run",
            "-d",
            "--network",
            "none",
            "--cap-drop=ALL",
            "alpine:3.23",
            "tail",
            "-f",
            "/dev/null",
        )
        .decode()
        .strip()
    )
    try:

        def get(path):
            return docker(
                "exec", probe, "wget", "-qO-", f"http://127.0.0.1:8080/{path}"
            )

        with service(image, f"container:{probe}") as (container, start):
            listening(container)
            assert get("") == b"Hello, World!"
            elapsed = time.monotonic() - start
            print(f"Offline HTTP 200 after {elapsed:.3f}s", flush=True)
            assert elapsed < 2
            plain = get(f"head/{STEVE}?w=128")
            helmet = get(f"head/{STEVE}?w=128&helmet=turtle")
            assert plain.startswith(b"\x89PNG") and helmet.startswith(b"\x89PNG")
            assert plain != helmet
    finally:
        docker("rm", "-f", probe)


class Origin(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.server.requests.append(self.path)
        if self.path.startswith("/session/minecraft/profile/"):
            index = uuid.UUID(self.path.split("/")[-1]).int & 255
            texture = {
                "url": f"http://127.0.0.1:{self.server.server_port}/texture/{index:064x}"
            }
            if index % 2:
                texture["metadata"] = {"model": "slim"}
            value = base64.b64encode(
                json.dumps({"textures": {"SKIN": texture}}).encode()
            ).decode()
            data = json.dumps(
                {"properties": [{"name": "textures", "value": value}]}
            ).encode()
        elif self.path.startswith("/texture/"):
            buffer = io.BytesIO()
            skin(int(self.path.split("/")[-1], 16)).save(buffer, "PNG")
            data = buffer.getvalue()
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def compare(image, folder, upstream):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    config = folder / "config.toml"
    url = f"http://127.0.0.1:{upstream.server_port}"
    config.write_text(f"""
[server]
address = "127.0.0.1"
port = {port}
[rendering]
sample_count = 1
use_smaa = true
[mojank]
session_server = "{url}"
textures_server = "{url}"
mojang_api_server = "{url}"
session_server_rate_limit = 100
session_server_retries = 0
[caching.cache_biases]
"00000000-0000-4000-8000-000000000000" = "2h"
""")
    config.chmod(0o644)
    with service(image, "host", "-v", f"{config}:/nmsr/config.toml:ro") as (
        container,
        _,
    ):
        listening(container)
        assert not upstream.requests, upstream.requests
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=30)

        def fetch(path):
            conn.request("GET", path)
            reply = conn.getresponse()
            data = reply.read()
            assert reply.status == 200 and data.startswith(b"\x89PNG"), (
                path,
                data[:256],
            )
            return data

        result = {}
        for i in range(20):
            ident = uuid.UUID(int=i, version=4)
            for mode, width in MODES:
                path = f"/{mode}/{ident}?w={width}"
                result[path] = fetch(path)
            plain = f"/head/{ident}?w=128"
            turtle = plain + "&helmet=turtle"
            result[turtle] = fetch(turtle)
            assert result[turtle] != result[plain]
            body = f"/fullbody/{ident}?w=192"
            assert fetch(body + "&leggings=turtle_bolt_gold") == result[body]
        conn.close()
        assert len(upstream.requests) == 40, upstream.requests
        for group in [False, True]:
            images = [v for k, v in result.items() if ("helmet=" in k) == group]
            digest = hashlib.sha256(b"".join(images)).hexdigest()
            assert digest == BASELINE[len(images)], (len(images), digest)
            print(f"{len(images)} PNGs match 0142e32, SHA-256 {digest}", flush=True)


if __name__ == "__main__":
    offline(sys.argv[1])
    with (
        tempfile.TemporaryDirectory() as folder,
        ThreadingHTTPServer(("127.0.0.1", 0), Origin) as upstream,
    ):
        upstream.requests = []
        threading.Thread(target=upstream.serve_forever, daemon=True).start()
        try:
            compare(sys.argv[1], Path(folder), upstream)
        finally:
            upstream.shutdown()
