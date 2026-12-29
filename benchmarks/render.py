import concurrent.futures
import http.client
import json
import os
import random
import socket
import statistics
import subprocess
import sys
import threading
import time
import uuid
from pathlib import Path

from PIL import Image, ImageDraw

MODES = [
    ("face", 18),
    ("face", 22),
    ("face", 32),
    ("face", 36),
    ("face", 64),
    ("headiso", 128),
    ("frontbust", 120),
    ("fullbodyiso", 260),
    ("head", 128),
    ("bust", 192),
    ("fullbody", 192),
]


def skin(i):
    rng = random.Random(i)
    img = Image.new("RGBA", (64, 64))
    draw = ImageDraw.Draw(img)
    hair, eyes, shirt, pants = [
        tuple(rng.randrange(24, 200) for _ in range(3)) for _ in range(4)
    ]
    tone = rng.choice([(242, 187, 141), (183, 118, 83), (125, 79, 58), (221, 159, 119)])
    for rect, color in [
        ((0, 0, 31, 15), hair),
        ((8, 8, 15, 15), tone),
        ((0, 16, 15, 31), pants),
        ((16, 16, 55, 31), shirt),
        ((16, 48, 31, 63), pants),
        ((32, 48, 47, 63), shirt),
        ((40, 28, 55, 31), tone),
        ((32, 60, 47, 63), tone),
        ((20, 20, 27, 21), tone),
        ((22, 22, 25, 22), tone),
        ((8, 8, 15, 8 + i % 3), hair),
        ((11, 14, 12, 14), hair),
    ]:
        draw.rectangle(rect, color)
    for x in (9, 13):
        draw.line((x, 12, x + 1, 12), "white")
        draw.point((x + int(x == 9), 12), eyes)
    if i % 4:
        draw.rectangle((32, 0, 63, 9), shirt)
        draw.line((40, 10, 40 + i % 8, 10), eyes + (128 if i % 3 else 255,))
        draw.rectangle((20, 39, 27, 40), eyes)
    draw.line((20 + i % 8, 23, 20 + i % 8, 31), eyes)
    return img


def setup(folder, port):
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "config.toml").write_text(f"""
[server]
address = "127.0.0.1"
port = {port}
[rendering]
sample_count = 1
use_smaa = true
[features]
disable_armor_rendering = true
[mojank]
session_server = "http://127.0.0.1:1"
textures_server = "http://127.0.0.1:1"
mojang_api_server = "http://127.0.0.1:1"
default_skins_use_official_textures_server = false
session_server_retries = 0
""")
    ids = []
    for i in range(200):
        ident = str(uuid.UUID(int=i, version=4))
        ids.append(ident)
        entry = folder / "cache/resolved" / ident
        entry.mkdir(parents=True, exist_ok=True)
        (entry / "marker").write_bytes(bytes([i % 2]))
        skin(i).save(entry / "Skin.png")
    return ids


def process_memory(pid):
    fields = {}
    for line in Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines()[1:]:
        key, value, *_ = line.split()
        fields[key] = int(value)
    return [
        round(v / 1024, 2)
        for v in (fields["Private_Clean:"] + fields["Private_Dirty:"], fields["Rss:"])
    ]


def memory(pid):
    children = set()
    for path in Path(f"/proc/{pid}/task").glob("*/children"):
        try:
            children.update(path.read_text().split())
        except FileNotFoundError:
            pass
    total = process_memory(pid)
    for child in children:
        try:
            private, rss = process_memory(child)
            total[0] += private
            total[1] += rss
        except (FileNotFoundError, ProcessLookupError, KeyError):
            pass
    return total


def check_http(port, folder, ident):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
    url = f"/face/{ident}?w=64"
    conn.request("GET", url)
    reply = conn.getresponse()
    assert reply.read() == (folder / "face-64-0.png").read_bytes()
    tag = reply.getheader("ETag")
    policy = reply.getheader("Cache-Control")
    assert "stale-while-revalidate=" in policy
    for method in ["GET", "HEAD"]:
        conn.request(method, url, headers={"If-None-Match": f'"old", W/{tag}'})
        reply = conn.getresponse()
        assert reply.status == 304 and reply.read() == b""
        assert (
            reply.getheader("ETag") == tag
            and reply.getheader("Cache-Control") == policy
        )
    conn.request("GET", f"/face/{ident}?w=1")
    reply = conn.getresponse()
    assert reply.status == 400 and reply.getheader("Cache-Control") == "no-store"
    reply.read()
    path = folder / "cache/resolved" / ident / "Skin.png"
    original = path.read_bytes()
    try:
        skin(1).save(path)
        conn.request("GET", url, headers={"If-None-Match": tag})
        reply = conn.getresponse()
        assert reply.status == 200 and reply.getheader("ETag") != tag
        assert reply.read() == (folder / "face-64-1.png").read_bytes()
    finally:
        path.write_bytes(original)
    body = (
        b'--test\r\nContent-Disposition: form-data; name="skin"; filename="skin.png"\r\n'
        b"Content-Type: image/png\r\n\r\n"
        + original
        + b'\r\n--test\r\nContent-Disposition: form-data; name="w"\r\n\r\n64\r\n--test--\r\n'
    )
    conn.request(
        "POST", "/face", body, {"Content-Type": "multipart/form-data; boundary=test"}
    )
    reply = conn.getresponse()
    assert (
        reply.status == 200 and reply.read() == (folder / "face-64-0.png").read_bytes()
    )
    conn.close()
    print(
        "Conditional GET/HEAD, bad width, skin change and multipart POST passed",
        flush=True,
    )


def run(exe, folder):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    ids = setup(folder, port)
    env = dict(
        os.environ,
        WGPU_BACKEND="vulkan",
        RUST_LOG="info",
        MESA_SHADER_CACHE_DIR=str(folder / "mesa"),
    )
    command = [exe]
    name = None
    if str(exe).startswith("docker:"):
        name = f"nmsr-bench-{uuid.uuid4()}"
        command = [
            "docker",
            "run",
            "--rm",
            "--name",
            name,
            "--network",
            "host",
            "--user",
            f"{os.getuid()}:{os.getgid()}",
            "-v",
            f"{folder}:/bench",
            "-w",
            "/bench",
            "-e",
            "MESA_SHADER_CACHE_DIR=/bench/mesa",
            "-e",
            "WGPU_BACKEND=vulkan",
            str(exe)[7:],
        ]
        if (folder / "nmsr-aas").exists():
            command.append("/bench/nmsr-aas")
    proc = subprocess.Popen(
        command, cwd=folder, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT
    )
    ready = threading.Event()

    def log():
        with (folder / "server.log").open("wb") as file:
            for line in proc.stdout:
                file.write(line)
                file.flush()
                if b"Listening on" in line:
                    ready.set()
        ready.set()

    threading.Thread(target=log, daemon=True).start()
    local = threading.local()

    def fetch(args):
        i, mode, w = args
        if not hasattr(local, "conn"):
            local.conn = http.client.HTTPConnection("127.0.0.1", port, timeout=60)
        start = time.perf_counter()
        local.conn.request("GET", f"/{mode}/{ids[i]}?w={w}")
        response = local.conn.getresponse()
        data = response.read()
        elapsed = (time.perf_counter() - start) * 1000
        assert response.status == 200 and data.startswith(b"\x89PNG"), (
            response.status,
            data[:256],
        )
        if i < 20:
            (folder / f"{mode}-{w}-{i}.png").write_bytes(data)
        return elapsed

    try:
        assert ready.wait(90) and proc.poll() is None, folder / "server.log"
        time.sleep(1)
        pid = (
            proc.pid
            if name is None
            else int(
                subprocess.check_output(
                    ["docker", "inspect", "-f", "{{.State.Pid}}", name]
                )
            )
        )
        result = {"idle": memory(pid)}
        print(result, flush=True)
        jobs = [(i, *([MODES[4]] * 5 + MODES[5:8])[i % 8]) for i in range(200)]
        for label in ["burst", "repeat"]:
            samples = []
            done = threading.Event()

            def sample(done=done, samples=samples):
                while not done.wait(0.01):
                    samples.append(memory(pid))

            monitor = threading.Thread(target=sample)
            monitor.start()
            try:
                with concurrent.futures.ThreadPoolExecutor(8) as pool:
                    times = list(pool.map(fetch, jobs))
            finally:
                done.set()
                monitor.join()
            samples.append(memory(pid))
            result[label] = {
                "peak": list(map(max, zip(*samples))),
                "p50": statistics.median(times),
                "p99": sorted(times)[197],
                "first": times[0],
            }
            print(label, result[label], flush=True)
        for mode, w in MODES:
            for i in range(20):
                fetch((i, mode, w))
        time.sleep(12)
        result["rest"] = memory(pid)
        print("rest", result["rest"], flush=True)
        (folder / "metrics.json").write_text(json.dumps(result, indent=2))
        if "--check" in sys.argv:
            check_http(port, folder, ids[0])
    finally:
        if name and proc.poll() is None:
            subprocess.run(["docker", "stop", "-t", "5", name], check=True)
        else:
            proc.terminate()
        proc.wait(timeout=10)


if __name__ == "__main__":
    run(
        sys.argv[1]
        if sys.argv[1].startswith("docker:")
        else Path(sys.argv[1]).resolve(),
        Path(sys.argv[2]).resolve(),
    )
