set -e
for tool in findmnt sfdisk partx udevadm; do
    command -v "$tool" >/dev/null || { echo "roomy-grow-disk needs $tool, which is not installed" >&2; exit 1; }
done
mkdir -p /usr/local/bin
cat > /usr/local/bin/roomy-grow-disk <<\EOF
#!/bin/sh
# Grows the system partition and its file system into a virtual disk that became larger.
part=$(readlink -f "$(findmnt -nvo SOURCE /)")
sys=$(readlink -f "/sys/class/block/${part##*/}")
# Encrypted disks and logical volumes are not plain partitions: leave them alone.
[ -r "$sys/partition" ] || exit 0
disk=${sys%/*}
# Only a disk that became larger is grown into: space left free on purpose stays free.
size=$(cat "$disk/size")
seen=/var/lib/roomy-grow-disk
last=$(cat "$seen" 2>/dev/null) || last=
if [ -z "$last" ] || [ "$size" -le "$last" ]; then
    echo "$size" > "$seen"
    exit 0
fi
case $(findmnt -nvo FSTYPE /) in
    btrfs) tool=btrfs ;;
    ext[234]) tool=resize2fs ;;
    xfs) tool=xfs_growfs ;;
    *) exit 0 ;;
esac
command -v "$tool" || exit 1
number=$(cat "$sys/partition")
start=$(cat "$sys/start")
end=$((start + $(cat "$sys/size")))
for other in "$disk"/*/start; do
    [ "$(cat "$other")" -le "$start" ] || exit 0
done
if [ $((size - end)) -gt 20480 ]; then
    echo ", +" | sfdisk --no-reread --force -N "$number" "/dev/${disk##*/}" || exit 1
    partx --update --nr "$number" "/dev/${disk##*/}" || exit 1
fi
case $tool in
    btrfs) btrfs filesystem resize max / ;;
    resize2fs) resize2fs "$part" ;;
    xfs_growfs) xfs_growfs / ;;
esac || exit 1
echo "$size" > "$seen"
# Tells the desktop to read the new size.
udevadm trigger --action=change "$sys"
EOF
chmod 755 /usr/local/bin/roomy-grow-disk
cat > /etc/systemd/system/roomy-grow-disk.service <<\EOF
[Unit]
Description=Grow the system partition into a larger virtual disk
[Service]
Type=oneshot
ExecStart=/usr/local/bin/roomy-grow-disk
[Install]
WantedBy=multi-user.target
EOF
cat > /etc/udev/rules.d/90-roomy-grow-disk.rules <<\EOF
ACTION=="change", SUBSYSTEM=="block", ENV{RESIZE}=="1", RUN+="/usr/bin/systemctl --no-block start roomy-grow-disk.service"
EOF
udevadm control --reload
systemctl daemon-reload
systemctl enable --now roomy-grow-disk.service
