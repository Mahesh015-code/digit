#!/usr/bin/env bash
# Test source upgrades without altering the build tree or the real installation.
set -euo pipefail
export LC_ALL=C
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/target/release" "$tmp/mock"
cp Makefile "$tmp/"
ln -s "$PWD/data" "$PWD/packaging" "$tmp/"
cd "$tmp"
export DESTDIR="$tmp/root" PREFIX=/opt/digit FONTS=
for b in digit digitctl digit-settings digit-store digit-files digit-snap digit-device-support; do
    echo previous > "target/release/$b"
    chmod +x "target/release/$b"
done
make -s install
grep -Fxq 'Exec=/opt/digit/bin/digit-session niri' "$DESTDIR/usr/share/wayland-sessions/digit-niri.desktop"
echo custom > "$DESTDIR/etc/pam.d/digit"
rm "$DESTDIR/opt/digit/bin/digitctl"
cp -a "$DESTDIR" "$tmp/previous"
for file in target/release/*; do echo updated > "$file"; done

expect_failure() {
    if "$@" > "$tmp/log" 2>&1; then
        echo "Expected an installation failure" >&2
        exit 1
    fi
    diff -r "$tmp/previous" "$DESTDIR"
}

mv target/release/digit-settings missing
expect_failure make -s install
grep -q 'digit-settings' "$tmp/log"
mv missing target/release/digit-settings
mkdir fonts
echo damaged > fonts/ReadexPro.ttf
expect_failure make -s install FONTS=fonts
grep -q 'ReadexPro.ttf' "$tmp/log"

cat > mock/install <<'EOF'
#!/bin/bash
if [[ $3 == target/release/digit-settings ]]; then exit 47; fi
exec install "$@"
EOF
chmod +x mock/install
expect_failure make -s install INSTALL="$tmp/mock/install"
grep -q 'Error 47' "$tmp/log"

rm mock/install
export REAL_MV=$(command -v mv)
cat > mock/mv <<'EOF'
#!/bin/bash
if [[ $3 == */new && $4 == */digit-settings ]]; then
    grep -qx updated "$DESTDIR/opt/digit/bin/digit" || exit 1
    if [[ ${INTERRUPT:-} == yes ]]; then
        kill -TERM "$PPID"
        exec "$REAL_MV" "$@"
    fi
    exit 48
fi
exec "$REAL_MV" "$@"
EOF
chmod +x mock/mv
expect_failure env PATH="$tmp/mock:$PATH" make -s install
grep -q 'Error 48' "$tmp/log"
expect_failure env INTERRUPT=yes PATH="$tmp/mock:$PATH" make -s install
grep -q 'Error 143' "$tmp/log"

make -s install
grep -qx updated "$DESTDIR/opt/digit/bin/digit"
grep -qx custom "$DESTDIR/etc/pam.d/digit"
test -z "$(find "$DESTDIR" -name '.digit-install.*' -print -quit)"

# Only unchanged, regular device rules belong to the source uninstaller.
rules=$DESTDIR/etc/udev/rules.d
mkdir -p "$rules"
cp data/udev/70-digit-barracuda.rules "$rules/"
echo custom > "$rules/70-digit-barracuda-x-0550.rules"
ln -s "$PWD/data/udev/70-digit-barracuda-x-0552.rules" "$rules/70-digit-barracuda-x-0552.rules"
make -s uninstall
test ! -e "$rules/70-digit-barracuda.rules"
grep -qx custom "$rules/70-digit-barracuda-x-0550.rules"
test -L "$rules/70-digit-barracuda-x-0552.rules"
grep -qx custom "$DESTDIR/etc/pam.d/digit"
