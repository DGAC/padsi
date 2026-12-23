#!/bin/bash

gdbus call --session -d padsi.testing.AppsService -o /padsi/testing/AppsService -m padsi.testing.Echo.Echo 'hello'
