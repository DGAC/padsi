# D-Bus testing environment

This directory contains the D-Bus router testing script `dbus-router-test.py` which starts:
1. a bubble using the **bwrap** tool where applications can be run via the `_apps.sh` script. This script also runs, _in the created bubble_:
  - a session D-Bus service
  - a local D-Bus echo service which can be accessed via the local session D-Bus service e.g. like:
    ~~~
    gdbus call --session -d padsi.testing.AppsService -o /padsi/testing/AppsService -m padsi.testing.Echo.Echo 'hello'
    ~~~
2. a D-Bus router process routing between the D-Bus session bus started step 1 and the real D-Bus session of the current UI environment;
3. an application process in the bubble created step 1 (executed by the `apps.sh` script)
4. a D-Bus echo service which can be accessed via the host's session D-Bus service e.g. like:
  ~~~
  gdbus call --session -d padsi.testing.HostService -o /padsi/testing/HostService -m padsi.testing.Echo.Echo 'hello'
  ~~~

The main process (`dbus-router-test.py`) then terminates when the main application run in the applications' bubble (started step 3) terminates.

The D-Bus echo service is implemented using **pydbus** (`python3-pydbus` package in Debian) and provides:
- the `Echo` method which simply sends back the decorated received string
- the `EchoSignal` emitted when the `Echo` method is called
- the `Err` method which simply raises an exception

Monitoring the signals emitted by each echo service can be done using the `dbus-monitor` tool:
~~~bash
dbus-monitor --session "type='signal',interface='padsi.testing.Echo'"
~~~

## Running the echo service

Use:
~~~bash
./echo-service.py HostService
~~~
