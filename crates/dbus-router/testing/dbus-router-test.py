#!/usr/bin/python3

import os
import shutil
import stat
import subprocess
import sys
import time


class TestException(Exception):
    pass

class ProcessHandler:
    def __init__(self):
        self.process:subprocess.Popen|None=None
        self.testdir=os.path.realpath(os.path.dirname(__file__))

    def __del__(self):
        self.stop()

    def stop(self):
        if self.process is not None:
            self.process.kill()
            self.process=None

    def wait(self):
        if self.process is not None:
            self.process.wait()
            self.process=None

class AppsBubble(ProcessHandler):
    """Class to control running applications is a dedicated BubbleWrap environment.
    Starts a D-Bus session bus and run a single application
    """
    def __init__(self):
        super().__init__()
        self._tmpdir=os.path.join(self.testdir, "tmp", "apps")
        self._homedir=os.path.join(self.testdir, "tmp", "home")
        os.makedirs(self._tmpdir, exist_ok=True)
        os.makedirs(self._homedir, exist_ok=True)

    def start(self, dbus_router_socket:str, app_path:str):
        if self.process is not None:
            raise TestException("AppsBubble already started")

        # give access to the Wayland socket
        # mount the directory where the DBus router socket is and set the

        wayland_args:list[str]=[]
        runtime_dir=os.environ.get("XDG_RUNTIME_DIR")
        if runtime_dir is not None:
            wayland_args=[
                "--bind", runtime_dir, "/runtime",
                "--setenv", "XDG_RUNTIME_DIR", "/runtime",
                "--setenv", "WAYLAND_DISPLAY", os.environ.get("WAYLAND_DISPLAY", "wayland-0")
            ]

        args=["/usr/bin/bwrap", "--new-session",
            "--unshare-pid", "--unshare-net", "--unshare-ipc",
            "--dir", "/tmp",
            "--dir", "/var",
            "--symlink", "../tmp", "var/tmp",
            "--proc", "/proc",
            "--tmpfs", "/tmp",
            "--ro-bind", "/sys/", "/sys/",
            "--ro-bind", "/usr", "/usr",
            "--ro-bind", "/etc", "/etc",
            "--dev-bind", "/dev", "/dev",
            "--symlink", "usr/lib", "/lib",
            "--symlink", "usr/lib64", "/lib64",
            "--symlink", "usr/bin", "/bin",
            "--symlink", "usr/sbin", "/sbin",
            "--symlink", "/run", "/var/run",
            "--die-with-parent", "--clearenv",
            "--chdir", "/testing/tmp/home",
            "--setenv", "PATH", "/usr/local/bin:/usr/bin:/bin",
            "--setenv", "HOME", "/testing/tmp/home",
            "--setenv", "LANG", os.environ.get("LANG", "C"),
            "--setenv", "DBUS_SESSION_BUS_ADDRESS", f"unix:path=/router/{os.path.basename(dbus_router_socket)}",
            "--ro-bind", os.path.dirname(dbus_router_socket), "/router",
            "--bind", self.testdir, "/testing"] + wayland_args + ["/testing/_apps.sh", app_path]

        #print(f"AppsBubble ==> args= {" ".join(args)}")
        self.process=subprocess.Popen(args)
        print(f"AppsBubble ==> dbus router socket: {dbus_router_socket}")
        print(f"AppsBubble ==> pid: {self.process.pid}")

    def stop(self):
        super().stop()
        if os.path.isdir(self._tmpdir):
            shutil.rmtree(self._tmpdir)
        if os.path.isdir(self._homedir):
            shutil.rmtree(self._homedir)

    @property
    def dbus_socket(self) -> str:
        if self.process is None:
            raise TestException("bubble is not yet started")

        counter=0
        while counter<5:
            counter+=1
            time.sleep(0.2)
            try:
                for fname in os.listdir(self._tmpdir):
                    if fname.startswith("dbus-"):
                        fpath=os.path.join(self._tmpdir, fname)
                        mode = os.stat(fpath).st_mode
                        if stat.S_ISSOCK(mode):
                            return os.path.realpath(fpath)
            except FileNotFoundError:
                pass
        raise TestException("could not find D-Bus socket file in AppsBuble (maybe D-Bus session not running)")

class DBusRouter(ProcessHandler):
    """Class to control the D-Bus router"""
    def __init__(self):
        super().__init__()
        self._tmpdir=os.path.join(self.testdir, "tmp", "router")
        os.makedirs(self._tmpdir, exist_ok=True)

    @property
    def dbus_socket(self) -> str:
        return os.path.realpath(os.path.join(self._tmpdir, "dbus-router.sock"))

    def start(self, apps_dbus_socket:str):
        host_dbus_socket=self.get_host_dbus_socket()
        print(f"DBusRouter ==> start({host_dbus_socket=}, {apps_dbus_socket=})")
        args=["./dbus-router", "--notifications", "--screensaver", "--screenshare", host_dbus_socket, apps_dbus_socket, self.dbus_socket]
        env=os.environ.copy()
        env["LOG_DIR"]=self._tmpdir
        env["TRACING"]="1"
        #env["TOKIO_WORKER_THREADS"]="1"
        try:
            self.process=subprocess.Popen(args, env=env, stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
            print(f"DBusRouter ==> pid: {self.process.pid}")
            print(f"DBusRouter ==> loggin to: {self._tmpdir}")
        except Exception as e: # noqa: BLE001
            raise TestException(f"could not run dbus-router: {e}")

    def cleanup(self):
        if os.path.isdir(self._tmpdir):
            shutil.rmtree(self._tmpdir)

    @staticmethod
    def get_host_dbus_socket() -> str:
        spec=os.environ.get("DBUS_SESSION_BUS_ADDRESS")
        if spec is None:
            raise TestException("the DBUS_SESSION_BUS_ADDRESS environment variable is not defined")
        # spec should look like "unix:path=/run/user/1000/bus"
        (key, value)=spec.split("=", maxsplit=1)
        if key!="unix:path":
            raise TestException(f"unexpected DBUS_SESSION_BUS_ADDRESS environment variable value '{spec}'")
        (path, *_)=value.split(",")
        if not os.path.exists(path):
            raise TestException(f"DBUS_SESSION_BUS_ADDRESS pointer '{path}' is not a file")
        return path

    def generate_report(self):
        print("Generating report")
        for fname in os.listdir(self._tmpdir):
            if fname.endswith(".json"):
                fpath=os.path.join(self._tmpdir, fname)
                renderer=os.path.join(os.path.dirname(__file__), "renderer.py")
                if not os.path.exists(renderer):
                    raise TestException(f"Renderer script '{renderer}' is missing")
                args=[renderer, "report", fpath, "--prefix", "report-testing", "--format", "pdf", "--debug"]
                proc=subprocess.run(args, capture_output=False, check=False)
                if proc.returncode!=0:
                    raise TestException("could not run renderer.py program")

class EchoService(ProcessHandler):
    """Class to control the example Echo D-Bus service to be accessed via the real D-Bus session"""
    def __init__(self):
        super().__init__()

    def start(self):
        args=[os.path.join(self.testdir, "echo-service.py"), "HostService"]
        self.process=subprocess.Popen(args, stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
        print(f"EchoService ==> pid: {self.process.pid}")


if __name__=="__main__":
    try:
        print("Building using Cargo...")
        try:
            proc=subprocess.run(["cargo", "build"], capture_output=True, text=True, check=False)
            if proc.returncode!=0:
                raise Exception(f"Could not build using Cargo: {proc.stderr}") # noqa: TRY002
            if os.path.exists("/bubble/run"):
                raise TestException("must be run from the host")
        except FileNotFoundError:
            print("Could not build using Cargo: 'cargo' not found, BUILD MIGHT BE OUT OF DATE", file=sys.stderr)
        except Exception as e: # noqa: BLE001
            raise Exception(f"Could not build using Cargo: {e}") # noqa: TRY002

        router=DBusRouter()
        apps=AppsBubble()
        echo=EchoService()
        apps.start(router.dbus_socket, "foot")
        router.start(apps.dbus_socket)
        echo.start()
        try:
            print("Waiting for the application process to terminate")
            apps.wait()
        except KeyboardInterrupt:
            pass
        finally:
            router.stop()
            apps.stop()
            echo.stop()
            try:
                router.generate_report()
            except TestException as e:
                print(f"Error: {e}")
            router.cleanup()
            os.rmdir(os.path.join(router.testdir, "tmp"))
    except Exception as e: # noqa: BLE001
        print(f"Error: {e}", file=sys.stderr)
        sys.exit(1)
