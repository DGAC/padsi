#!/bin/bash

# env. backup
dbus="$DBUS_SESSION_BUS_ADDRESS"

# starting D-Bus session
mkdir -p /testing/tmp/apps # as in the dbus-session.conf file
eval $(dbus-launch --sh-syntax --config-file /testing/dbus-session.conf)

# running the Echo service via the D-Bus session
/testing/echo-service.py AppsService &

# log env. variables
mkdir -p /testing/tmp/home
env_file="/testing/tmp/home/env.txt"
echo ">>> environment variables" > "$env_file"
env >> "$env_file"

# ask other apps to use the D-Bus router
export DBUS_SESSION_BUS_ADDRESS="$dbus"
echo -e "\n>>> env. variable to route though the D-Bus router" >> "$env_file"
echo "DBUS_SESSION_BUS_ADDRESS=$DBUS_SESSION_BUS_ADDRESS" >> "$env_file"

# running any program passed in arguments
exec $@ >/dev/null 2>&1
