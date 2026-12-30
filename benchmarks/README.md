# Small renderer measurements

## Client requests

The counts below refer to calls in application code. Loops, shared components, and browser and edge caching affect the traffic split. No access logs or player data were used.

| Source | Face | Other requests |
| --- | ---: | --- |
| [Website](https://github.com/SequoiaWynncraft/sequoia-web/tree/596c16885a57f13e06533273288f479dc379bf1f/frontend/src) | 13 | One headiso at 128, one frontbust at 120, two fullbodyiso at 260 |
| [Map](https://github.com/OneNoted/sequoia-map/tree/359ad39b8e9ed614f799562f6c0cafd5860ede28/client/src) | 6 | None |
| [Mod](https://github.com/SequoiaWynncraft/Sequoia-mod/blob/ddfbf70dbe0b4f2307c72ac55eeff26888d7b2ac/src/main/java/com/seqwawa/seq/map/MapPlayerHeadRenderer.java) | 1 | None |

A face uses an orthographic camera with an eight-unit head inside a nine-unit frame. The hat fills the outer frame. SMAA also blends edges inside the image. For synthetic skin 01 without a hat, a centered nearest-neighbor 56-pixel crop on a transparent 64-pixel canvas differed from the baseline at 341 of 4,096 pixels. The service keeps the original pipeline on a miss, including for faces.

## Operation

The HTTP process resolves player and texture data first. Matching GET and HEAD renders can share a PNG across player names or UUIDs when the textures, effective model, features and settings agree. Concurrent identical requests share a render. This FIFO cache holds at most 2,048 PNGs and 4 MiB of PNG data. A single worker handles misses over pipes and exits after 5 to 10 seconds of inactivity. A cold miss pays for starting Mesa and its shaders. The worker reads the same configuration as the service. Restart the service to apply changes.

The original service emitted a strong ETag over PNG bytes, a public max-age based on resolution lifetime (15 hours by default, 15 minutes in the sample), and shorter or no caching for fallbacks. It always returned the image for a matching validator. The new service supports conditional GET and HEAD with HTTP 304. Fresh finite responses allow up to 60 seconds of stale-while-revalidate, capped at the configured max-age. Custom requests, permanent entries, stale results and fallbacks keep their prior policies. The edge must include the query string in its cache key and forward validators. It still needs to revalidate mutable player URLs.

Disk cleanup runs at startup and at the configured interval. It removes expired names as well as resolutions and textures. The oldest remaining entries over `caching.max_entries_per_cache` (8,192 by default) are removed in each category. Pinned entries and textures still linked from retained resolutions are exempt. The limit is a cleanup target in entries, so space can grow between sweeps. Retaining last-known-good data allows the existing upstream outage fallback.

The Docker build uses the local checkout. Pass `--build-arg NMSR_REVISION="$(git rev-parse --short=12 HEAD)"` to include a revision in logs and version headers. The runtime keeps Debian Bookworm's lavapipe driver, links the LLVM 15 symbols it imports from Debian's static archives and checks runtime dependencies with `ldd -r`. Test again when changing the driver, LLVM ABI or target architecture. The original licenses and an archive of package notices are included.

## Results on Hephaestus

Both executables were built in release mode with ThinLTO for Debian Bookworm on x86-64. The baseline used the distribution's Mesa driver and full LLVM 15 library. The candidate used the final scratch image. Timings are from a single paired run on a shared host.

| Measurement | 0142e32 | Small renderer |
| --- | ---: | ---: |
| Private memory before first request, MiB | 86.4 | 16.0 |
| Peak private memory during the first burst, MiB | 179.5 | 71.9 |
| Peak RSS during the first burst, MiB | 179.5 | 88.8 |
| Private memory after idle, MiB | 195.7 | 19.6 |
| First burst p50 / p99, ms | 53.75 / 1,374.36 | 74.05 / 750.49 |
| Repeat burst p50 / p99, ms | 52.87 / 77.82 | 2.85 / 17.44 |

The worker serializes uncached renders to limit live graphics resources. The median for a burst of distinct uncached pictures rose by 20.3 ms. Repeat requests can skip the worker. All 220 comparison PNGs were byte-identical across the two builds.

The production image size supplied for comparison was 1.86 GB. Docker reported 99,390,712 bytes of disk usage for the candidate, including 28.3 MB of compressed content. Its unpacked layers total about 71 MB.

## Reproduction

Use Linux with Vulkan software rendering, Python 3 and Pillow 10.1 or later. Give each run a fresh directory. It contains only generated inputs, outputs, logs and measurements. The harness binds to loopback, disables armor downloads, points upstream services at an unused local port and seeds 200 distinct synthetic UUIDs and skin files. Both builds use the Ears feature, sample count 1 and SMAA. No player lookups, network latency or edge hits enter the timings.

Run the baseline binary from commit `0142e32e42684979b33104a6a5cd10b8788cc87a` with the same Mesa version. For a containerized baseline, put the Linux executable named `nmsr-aas` in the baseline output directory before running against a Bookworm image with libssl3, libvulkan1 and mesa-vulkan-drivers. The harness also accepts a local executable path in place of a Docker reference.

```sh
docker build -t nmsr:small .
python benchmarks/render.py docker:baseline "$scratch/before"
python benchmarks/render.py docker:nmsr:small "$scratch/after" --check
python benchmarks/compare.py "$scratch/before" "$scratch/after" "$scratch/sheets"
```

Eight HTTP clients issue 200 GETs, then repeat them. Every eight players request five 64-pixel faces and one each of headiso, frontbust and fullbodyiso at the website widths. Timings include queuing, worker startup, PNG encoding and localhost transfer. The 99th percentile uses the 198th sorted time. The memory sampler sums private clean and dirty pages and reports RSS separately for the server and worker together, in MiB. It samples roughly every 10 ms during bursts. Rest is measured 12 seconds after rendering the comparison set. The mixed load is synthetic and deliberately exercises all four routes.

The [comparison sheets](sheets/) pair the first 20 skins at five face widths and six other views. The pixel check compares the original RGBA buffers at native size, including alpha. Small images are enlarged by integer factors only for viewing.

## Offline startup

The image contains 15 armour textures, 36 trim textures and 18 default skins. The build downloads armour and trims from pinned commits and verifies the SHA-256 digests in [the manifest](../docker/armor.sha256). The default skin IDs in [the resolver](../nmsr-aas/src/model/resolver/default_skins.rs) are their SHA-256 digests. The build verifies those downloads too. The files live in `/nmsr/assets`, outside the writable cache. Keep images containing these assets private.

Cache biases still control retention. Entries resolve on their first request. The default configuration uses the bundled default skins, and a custom default texture server remains available with `default_skins_use_official_textures_server = false`. Turtle armour is helmet-only. A missing base texture suppresses its trims, a missing trim leaves the base visible, and invalid PNGs still raise an error.

Run `python benchmarks/startup.py nmsr:small` on Linux with Docker's default seccomp profile enabled and `alpine:3.23` available for the HTTP probe. The service runs as UID and GID 10001 with a read-only root, no capabilities, no new privileges, and empty tmpfs mounts at `/tmp` and `/nmsr/cache`. It shares a network namespace with a probe started with `--network none`. On Hephaestus the first HTTP 200 took 0.79 seconds from `docker start`, including the probe command. The probe also renders a bundled default with and without a turtle helmet.

A second empty-cache run uses loopback HTTP for 20 synthetic UUIDs. It checks for zero upstream requests at startup, even with a configured cache bias, and one profile and one skin fetch per player. The test compares SHA-256 digests of the concatenated PNGs in player and mode order against release build `0142e32` on x86-64 Bookworm. All 220 original PNGs and 20 additional turtle helmet heads at width 128 matched. The reference used the same generated skins and a cache populated with the verified armour and trim files. An unused empty file at the old turtle layer 2 path let the reference start. The new image needs no placeholder. Requests for trimmed turtle leggings also matched the unarmoured body.

## Texture transport and outages

Skin and cape URLs in a session profile must point to `textures.minecraft.net` or the configured texture server origin. The renderer uses HTTPS for Mojang's host, including when a profile specifies HTTP. The outbound HTTP client refuses port 80. For a custom origin, the scheme and authority must match `mojank.textures_server`.

Name, profile, skin and cape lookups share an 850 ms network budget across retries. A stale player keeps their last good skin during an outage. A cold fallback reads the default without writing a player or texture cache entry and returns `X-NMSR-Fallback-Reason: upstream-unavailable` and `Cache-Control: no-store`. The built-in defaults require no network. A custom default server can use the remainder of one second from the start of resolution. Rendering and worker startup are separate from that deadline.

Run `python benchmarks/texture_tls.py nmsr:small` with Docker, OpenSSL and the dependencies above. The probe uses `python:3-alpine` by default. It runs in an isolated network namespace with a temporary certificate, stalls a profile, checks the fallback and repeats the request after recovery. The synthetic profiles advertise HTTP URLs for both skin and cape. The probe counts one TLS request per new texture and zero HTTP texture requests. The Rust resolver tests also check the empty cache and stale player paths.
