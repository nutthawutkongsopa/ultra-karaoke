# Run by direct.rs as root: a second interface on a Wi-Fi card in use, and a Wi-Fi made with it, until the input ends.
# NetworkManager would turn the interface into an ordinary one, and most cards can only have one of those.
# Arguments: card, MHz, interface, bridge, name. The password is the first line of the input.
card=$1 mhz=$2 extra=$3 bridge=$4 name=$5
IFS= read -r password
say() { echo "$1"; exit; }
leave=/run/NetworkManager/conf.d/ultra-karaoke.conf
dir=$(mktemp -d /run/ultra-karaoke.XXXXXX) || say "/run"
end() {
  [ "$ap" ] && kill "$ap"
  iw dev "$extra" del
  rm -rf "$dir" "$leave"
  nmcli general reload conf
}
trap 'end >/dev/null 2>&1' EXIT
trap exit HUP INT TERM

iw dev "$extra" del 2>/dev/null # left behind by a crash
mkdir -p "${leave%/*}"
printf '[device-ultra-karaoke]\nmatch-device=interface-name:%s\nmanaged=0\n' "$extra" >"$leave"
nmcli general reload conf
e=$(iw dev "$card" interface add "$extra" type __ap 2>&1) || say "iw: $e"
printf 'network={\nssid="%s"\nmode=2\nfrequency=%s\nkey_mgmt=WPA-PSK\nproto=RSN\npairwise=CCMP\ngroup=CCMP\npsk="%s"\n}\n' "$name" "$mhz" "$password" >"$dir/conf"
wpa_supplicant -D nl80211 -i "$extra" -b "$bridge" -c "$dir/conf" >"$dir/log" 2>&1 &
ap=$!
for _ in $(seq 75); do
  if grep -q AP-ENABLED "$dir/log"; then
    e=$(ip link set "$extra" master "$bridge" 2>&1) || say "ip: $e"
    echo on
    cat >/dev/null # until the program ends
    exit
  fi
  kill -0 "$ap" 2>/dev/null || break
  sleep 0.2
done
say "wpa_supplicant: $(grep -v '^Successfully' "$dir/log" | tail -n 3 | tr '\n' ' ')"
