set -eu

export PATH=/usr/lib/llvm-15/bin:$PATH
lib=/usr/lib/$(gcc -print-multiarch)
driver=$lib/libvulkan_lvp.so
mkdir -p /runtime/lib /runtime/usr/share/doc

nm -D --undefined-only "$driver" | sed -n 's/.* U \(.*\)@LLVM_15$/\1/p' > symbols
test -s symbols
{ echo 'LLVM_15 { global:'; sed 's/$/;/' symbols; echo 'local: *; };'; } > versions
sed 's/^/-Wl,-u,/' symbols > imports

g++ -fuse-ld=lld -Wl,--threads=4 -Wl,--icf=safe,-z,pack-relative-relocs -shared -s -o /runtime/lib/libLLVM-15.so.1 \
    -Wl,-soname,libLLVM-15.so.1,--version-script=versions,--gc-sections,-z,defs \
    @imports -Wl,--start-group /usr/lib/llvm-15/lib/libLLVM*.a -Wl,--end-group \
    -l:libz.so.1 -ltinfo -lm -ldl -lpthread -lffi

export LD_LIBRARY_PATH=/runtime/lib
ldd -r "$driver" "$lib/libvulkan.so.1" /nmsr-aas > dependencies 2>&1
if grep -E 'not found|undefined symbol' dependencies; then exit 1; fi
awk '$2 == "=>" && $3 ~ /^\// {print $3}' dependencies | sort -u | while read -r path; do
    case "$path" in
        /runtime/*) continue ;;
    esac
    cp -L "$path" /runtime/lib/
done
loader=$(readelf -l /nmsr-aas | sed -n 's/.*interpreter: \(.*\)]/\1/p')
cp --parents -L "$loader" /runtime
cp -L "$lib/libvulkan.so.1" /runtime/lib/
cp --parents "$driver" /usr/share/vulkan/icd.d/lvp_icd.*.json /etc/ssl/certs/ca-certificates.crt /runtime
cd /
tar -czf /runtime/usr/share/doc/licenses.tar.gz usr/share/doc/*/copyright usr/share/common-licenses
