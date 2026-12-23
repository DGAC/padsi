#!/bin/bash

gdbus call --session --dest org.freedesktop.Notifications --object-path /org/freedesktop/Notifications --method org.freedesktop.Notifications.Notify -- cmdline 0 '' 'Title' 'text' '[]' '{}' 0
