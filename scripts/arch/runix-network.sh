#!/bin/sh
# Bring up local networking for both the QEMU test image and real hardware.
# Loads common USB tethering drivers and lets dhcpcd manage every Ethernet
# interface, including interfaces that appear after boot (USB hotplug).
ip link set lo up 2>/dev/null || true
for module in usbnet rndis_host cdc_ether cdc_ncm cdc_mbim; do
    modprobe "$module" 2>/dev/null || true
done
exec /usr/bin/dhcpcd -B -4 -q -Z 'docker* veth* virbr* br-* dummy*'
