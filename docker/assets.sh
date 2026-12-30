set -eu

dest=${1:-assets}
mkdir -p "$dest"/material "$dest"/trims "$dest"/defaults
materials=https://raw.githubusercontent.com/InventivetalentDev/minecraft-assets/af628ec0e7977ec2f07c917d51413b4618a8cfcc/assets/minecraft/textures/models/armor
trims=https://raw.githubusercontent.com/NickAcPT/minecraft-assets/e6210001754b3717ae7c99f0d6c17fd358da09ec/assets/minecraft/textures/trims/models/armor

fetch() {
    curl -fsS --retry 3 --connect-timeout 10 --max-time 60 "$1" -o "$dest/$2.part"
    printf '%s  %s\n' "$3" "$dest/$2.part" | sha256sum --check --strict
    mv "$dest/$2.part" "$dest/$2"
}

while read -r hash path; do
    case "$path" in
        material/*) url=$materials ;;
        trims/*) url=$trims ;;
        *) exit 1 ;;
    esac
    fetch "$url/${path##*/}" "$path" "$hash"
done < docker/armor.sha256

hashes=$(sed -n 's/^ *"\([a-f0-9]\{64\}\)" *$/\1/p' nmsr-aas/src/model/resolver/default_skins.rs)
test "$(printf '%s\n' "$hashes" | sort -u | wc -l)" -eq 18
for hash in $hashes; do
    fetch "https://textures.minecraft.net/texture/$hash" "defaults/$hash" "$hash"
done
