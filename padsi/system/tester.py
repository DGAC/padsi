#!/usr/bin/python3

import asyncio
import json
import os

from padsi.config import Configuration
import vm_files

vm_id="win11"
verbose=False

async def main():
    uid=os.geteuid()

    print("==================== any zone ====================")
    gconf=Configuration("/etc/padsi")
    data=await vm_files.vm_files_analyse(gconf, uid, vm_id, verbose, None)
    print(f"{json.dumps(data, indent=4)}")

    for zone_name in gconf.get_zones_names():
        zone=gconf.get_zone(zone_name)
        if vm_id in zone.get_virtual_machine_ids():
            print(f"==================== {zone_name} ====================")
            data=await vm_files.vm_files_analyse(gconf, uid, vm_id, verbose, zone_name)
            print(f"{json.dumps(data, indent=4)}")

if __name__ == "__main__":
    asyncio.run(main())
