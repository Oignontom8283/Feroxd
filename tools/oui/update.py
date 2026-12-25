#!/usr/bin/env python3
"""Makes the compact table of the makers of network cards from the public registry of the IEEE.

    python3 tools/oui/update.py                 downloads the registry
    python3 tools/oui/update.py --file oui.csv  uses a copy already downloaded

Keeps the prefixes (the first three bytes of a hardware address) of the makers met on home and office networks, listed
below, under a short name, and writes `crates/feroxd/src/devices/oui.bin`:

    the number of makers (1 byte), their names (a length byte, then UTF-8),
    then for each prefix, in ascending order: the distance from the previous one (LEB128) and the maker (1 byte).

Then build Feroxd and commit the file. Only the Python standard library is used.
"""

import argparse
import csv
import io
import re
import urllib.request
from pathlib import Path

REGISTRY = "https://standards-oui.ieee.org/oui/oui.csv"
OUT = Path(__file__).resolve().parents[2] / "crates" / "feroxd" / "src" / "devices" / "oui.bin"

# short name: how the registry begins the name of the maker (regular expression, case ignored); the first match wins
MAKERS = [
    ("Apple", r"apple, inc"), ("Samsung", r"samsung"), ("Huawei", r"huawei"), ("Honor", r"honor device"),
    ("Xiaomi", r"xiaomi|beijing xiaomi"), ("Oppo", r"guangdong oppo"), ("Vivo", r"vivo mobile"),
    ("OnePlus", r"oneplus"), ("Realme", r"realme"), ("Google", r"google"), ("Nest", r"nest labs"),
    ("Motorola", r"motorola"), ("Nokia", r"nokia|hmd global"), ("Sony", r"sony"), ("LG", r"lg electronics|lg innotek"),
    ("HTC", r"htc corp"), ("TCL", r"tct mobile|tcl "), ("Tecno", r"tecno mobile|infinix|itel mobile"),
    ("Fairphone", r"fairphone"), ("BlackBerry", r"blackberry|rim$|research in motion"),
    ("Microsoft", r"microsoft"), ("Intel", r"intel corp"), ("Dell", r"dell"), ("HPE", r"hewlett packard enterprise|aruba"),
    ("HP", r"hewlett packard|hp inc"), ("Lenovo", r"lenovo|lcfc"), ("Asus", r"asus"), ("Acer", r"acer "),
    ("Gigabyte", r"giga-byte"), ("MSI", r"micro-star"), ("ASRock", r"asrock"), ("Fujitsu", r"fujitsu"),
    ("Toshiba", r"toshiba"), ("Panasonic", r"panasonic"), ("NEC", r"nec "), ("Sharp", r"sharp corp"),
    ("Framework", r"framework computer"), ("Supermicro", r"super micro"), ("IBM", r"ibm"), ("Oracle", r"oracle"),
    ("Elitegroup", r"elitegroup"), ("Pegatron", r"pegatron"), ("Quanta", r"quanta"), ("Compal", r"compal"),
    ("Wistron", r"wistron|wnc corp"), ("Foxconn", r"hon hai|cloud network tech|chongqing fugui"),
    ("Liteon", r"liteon|lite-on"), ("AzureWave", r"azurewave"), ("Murata", r"murata"), ("Realtek", r"realtek"),
    ("Broadcom", r"broadcom"), ("Qualcomm", r"qualcomm"), ("MediaTek", r"mediatek"), ("Ralink", r"ralink"),
    ("Atheros", r"atheros"), ("Marvell", r"marvell"), ("Mellanox", r"mellanox"), ("NVIDIA", r"nvidia"),
    ("AMD", r"advanced micro devices"), ("Gemtek", r"gemtek"), ("AMPAK", r"ampak"), ("FN-Link", r".*fn-link"),
    ("Raspberry Pi", r"raspberry"), ("Espressif", r"espressif"), ("Arduino", r"arduino"),
    ("Texas Instruments", r"texas instruments"), ("Silicon Labs", r"silicon lab"), ("Nordic", r"nordic semi"),
    ("Microchip", r"microchip|atmel"), ("STMicroelectronics", r"stmicro"), ("NXP", r"nxp|freescale"),
    ("Bouffalo Lab", r"bouffalo"), ("Telink", r"telink"), ("Quectel", r"quectel"), ("u-blox", r"u-blox"),
    ("Cisco Meraki", r"cisco meraki"), ("Linksys", r"cisco-linksys|linksys"), ("Cisco", r"cisco"),
    ("Juniper", r"juniper"), ("Arista", r"arista"), ("Extreme", r"extreme networks"), ("Ruckus", r"ruckus"),
    ("CommScope", r"commscope|arris"), ("Fortinet", r"fortinet"), ("Palo Alto", r"palo alto net"),
    ("SonicWall", r"sonicwall"), ("WatchGuard", r"watchguard"), ("Netgate", r"netgate|adi eng"), ("PC Engines", r"pc engines"),
    ("Ubiquiti", r"ubiquiti"), ("MikroTik", r"routerboard|mikrotik"), ("TP-Link", r"tp-link"), ("Netgear", r"netgear"),
    ("D-Link", r"d-link"), ("Zyxel", r"zyxel"), ("Tenda", r"tenda"), ("Mercusys", r"mercusys|shenzhen mercury"),
    ("Buffalo", r"buffalo"), ("Belkin", r"belkin"), ("eero", r"eero"), ("H3C", r"new h3c|hangzhou h3c"),
    ("Ruijie", r"ruijie"), ("DrayTek", r"draytek"), ("Teltonika", r"teltonika"), ("Edgecore", r"edgecore|accton"),
    ("Edimax", r"edimax"), ("TRENDnet", r"trendnet"), ("GL.iNet", r"gl technologies"), ("Peplink", r"peplink|pepwave"),
    ("AVM (Fritz!Box)", r"avm "), ("Free", r"freebox"), ("Sagemcom", r"sagemcom"), ("SFR", r"sfr"),
    ("Bouygues", r"bouygues"), ("Arcadyan", r"arcadyan"), ("Askey", r"askey"), ("Technicolor", r"technicolor|vantiva"),
    ("Actiontec", r"actiontec"), ("ADB", r"adb broadband"), ("2Wire", r"2wire"), ("Hitron", r"hitron"),
    ("Humax", r"humax"), ("Sercomm", r"sercomm"), ("MitraStar", r"mitrastar"), ("Ubee", r"ubee"), ("Kaon", r"kaon"),
    ("ZTE", r"zte"), ("Fiberhome", r"fiberhome"), ("Skyworth", r".*skyworth"), ("Sky", r"sky uk"),
    ("Vodafone", r"vodafone"), ("Gigaset", r"gigaset"), ("Devolo", r"devolo"), ("Compex", r"compex"),
    ("QNAP", r"qnap|icp electronics"), ("Synology", r"synology"), ("Asustor", r"asustor"), ("TerraMaster", r"terra.?master"),
    ("Western Digital", r"western digital"), ("Seagate", r"seagate|lacie"), ("iXsystems", r"ixsystems"),
    ("Thecus", r"thecus"), ("Drobo", r"drobo|data robotics"),
    ("Canon", r"canon"), ("Epson", r"seiko epson"), ("Brother", r"brother ind"), ("Lexmark", r"lexmark"),
    ("Kyocera", r"kyocera"), ("Ricoh", r"ricoh"), ("Xerox", r"xerox|fuji xerox"), ("Konica Minolta", r"konica"),
    ("Zebra", r"zebra tech"), ("OKI", r"oki electric"),
    ("Sonos", r"sonos"), ("Bose", r"bose"), ("Roku", r"roku"), ("Vizio", r"vizio"), ("Hisense", r".*hisense"),
    ("Philips", r"philips|signify|tp vision"), ("Denon/Marantz", r"d&m holdings|denon"), ("Yamaha", r"yamaha"),
    ("Onkyo", r"onkyo"), ("Harman", r"harman"), ("Bang & Olufsen", r"bang & olufsen"), ("Loewe", r"loewe"),
    ("Nintendo", r"nintendo"), ("Valve", r"valve"), ("Meta", r"meta platforms|oculus|facebook"),
    ("Amazon", r"amazon"), ("Ring", r"ring llc"), ("Blink", r"blink by amazon|immedia semi"), ("Wyze", r"wyze"),
    ("Tuya", r"tuya"), ("Shelly", r"allterco|shelly"), ("Sonoff", r"itead"), ("Ikea", r"ikea"), ("Netatmo", r"netatmo"),
    ("Somfy", r"somfy"), ("Legrand", r"legrand"), ("Schneider Electric", r"schneider elec"), ("Siemens", r"siemens"),
    ("Bosch", r"bosch|robert bosch"), ("Miele", r"miele"), ("Midea", r".*midea"), ("Haier", r".*haier"),
    ("Daikin", r"daikin"), ("Dyson", r"dyson"), ("iRobot", r"irobot"), ("Roborock", r".*roborock"),
    ("Ecovacs", r"ecovacs"), ("Withings", r"withings"), ("Garmin", r"garmin"), ("Fitbit", r"fitbit"),
    ("Resideo", r"resideo|honeywell"), ("Ecobee", r"ecobee"), ("Tado", r"tado"), ("Hikvision", r"hangzhou hikvision|hangzhou ezviz"),
    ("Dahua", r"zhejiang dahua"), ("Axis", r"axis comm"), ("Reolink", r"reolink"), ("Arlo", r"arlo"),
    ("Yealink", r"yealink|xiamen yealink"), ("Grandstream", r"grandstream"), ("Snom", r"snom"), ("Polycom", r"polycom"),
    ("Avaya", r"avaya"), ("Mitel", r"mitel|aastra"), ("APC", r"american power|apc by"), ("Eaton", r"eaton"),
    ("Tesla", r"tesla"), ("VMware", r"vmware"), ("Xen", r"xensource"), ("Parallels", r"parallels"),
    ("Proxmox", r"proxmox"), ("Rockwell", r"rockwell auto"), ("3Com", r"3com"), ("AzureWave", r"azurewave"),
    ("Creality", r".*creality"), ("Bambu Lab", r".*bambu"), ("Elgato", r"elgato|corsair"), ("Logitech", r"logitech"),
]

# prefixes that are given out by no registry but met everywhere
EXTRA = {0x525400: "QEMU/KVM", 0x080027: "VirtualBox", 0x00163E: "Xen"}


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--file")
    options = parser.parse_args()
    if options.file:
        text = Path(options.file).read_text(encoding="utf-8")
    else:
        request = urllib.request.Request(REGISTRY, headers={"User-Agent": "feroxd-oui-update"})
        with urllib.request.urlopen(request, timeout=120) as response:
            text = response.read().decode("utf-8")
    rules = [(name, re.compile(pattern, re.IGNORECASE)) for name, pattern in MAKERS]
    found = {}
    for row in csv.DictReader(io.StringIO(text)):
        owner = row["Organization Name"].strip()
        for name, rule in rules:
            if rule.match(owner):
                found[int(row["Assignment"], 16)] = name
                break
    found.update(EXTRA)
    names = sorted(set(found.values()))
    if len(names) > 255:
        raise SystemExit("too many makers for one byte")
    out = bytearray([len(names)])
    for name in names:
        raw = name.encode()
        out += bytes([len(raw)]) + raw
    last = 0
    for prefix in sorted(found):
        gap, last = prefix - last, prefix
        while gap >= 0x80:
            out.append(gap & 0x7F | 0x80)
            gap >>= 7
        out += bytes([gap, names.index(found[prefix])])
    OUT.write_bytes(out)
    unused = sorted({name for name, _ in MAKERS} - set(names))
    print(f"{len(found)} prefixes of {len(names)} makers, {len(out)} bytes; not in the registry: {unused}")


if __name__ == "__main__":
    main()
