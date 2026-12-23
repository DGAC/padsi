#
# Copyright (c) 2025-2026 DGAC/DSNA
#
# This file is part of PADSI.
#
# This software is free software: you can redistribute it and/or modify
# it under the terms of the GNU General Public License as published by
# the Free Software Foundation, either version 3 of the License, or
# (at your option) any later version.
#
# This software is distributed in the hope that it will be useful,
# but WITHOUT ANY WARRANTY; without even the implied warranty of
# MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
# GNU General Public License for more details.
#
# You should have received a copy of the GNU General Public License
# along with this software.  If not, see <http://www.gnu.org/licenses/>.
#


#
# PADSI object to represent a bubble in which the user's applications are running
#

from __future__ import annotations

import ipaddress
import os
import pwd
import re
import shutil
import subprocess
import syslog
import time

import psutil

import nsbubble
from padsi import config, misc

from .components import fuse
from .dbus import ZoneDBusRouter
from .vm.vmfiles import VMFiles
from .zone_foundations import ZoneFoundations
from .zone_infra import ZoneInfra
from .zone_userfiles import ZoneUserFiles


def _get_PATH_environ(uid:int) -> str|None:
    p1=psutil.Process(1) # system's init process
    for p2 in p1.children():
        if p2.uids().real==uid and p2.name()=="systemd":
            for p3 in p2.children():
                if p3.uids().real==uid and p3.name()=="gnome-shell":
                    return p3.environ().get("PATH")
    return None

class ZoneAppsException(Exception):
    pass

class ZoneApps(ZoneFoundations):
    """Instance of a zone in which user's applications are run
    """
    def __init__(
        self,
        global_conf: config.Configuration,
        zone_conf: config.Zone,
        uid: int,
        run_dir: str,
        logs_dir: str,
        zone_infra:ZoneInfra|None,
        zuf:ZoneUserFiles,
        ip_address:ipaddress.IPv4Interface|None,
        zone_service_socket:str|None=None,
        extra_root_cert:str|None=None,
        extra_env:dict[str,str]|None=None
    ):
        super().__init__("APPS", global_conf, zone_conf, None, uid, run_dir, logs_dir)
        self._z_infra=zone_infra
        self._zuf=zuf
        self._infra_dns_ip=zone_infra.bridge_ip.ip if zone_infra is not None else None
        self._zone_service_socket:str|None=zone_service_socket
        self._ip_address=ip_address
        self._extra_root_cert=extra_root_cert

        path=_get_PATH_environ(uid)
        self._extra_env={} if extra_env is None else extra_env.copy()
        if path is not None:
            self._extra_env["PATH"]=path
        self._extra_env["PYTHONPATH"]="/usr/share/padsi"

        self._dbus_env_in_host:dict[str,str]|None=None
        self._dbus_socket_path_in_host:str|None=None
        self._dbus_router:ZoneDBusRouter|None=None

        self._with_x11:bool|None=None # changed when forced

        self._fuse_socket:str|None=None
        if self.zone_conf.get_option(config.ZoneOptionType.FUSE).enabled:
            self._fuse_socket=os.path.join(self.run_dir, "padsi-fuse.sock")

        self._prepare_components()

    def _prepare_components(self):
        if self._fuse_socket is not None:
            user_def=pwd.getpwuid(self.uid)
            bhome_dir=os.path.join("/home", f"{user_def.pw_name}")
            comp=fuse.Fuse(self._fuse_socket, self._logs_dir)
            comp.declare_path_map(bhome_dir, self.home_dir)
            comp.declare_path_map("/bubble/run", self.run_dir)
            self.add_component(comp)

    @property
    def ip_address(self) -> ipaddress.IPv4Interface|None:
        """IP address as an ipaddress.IPv4Interface of the zone from
        the point of view of the zone's network
        """
        return self._ip_address

    @property
    def home_dir(self) -> str:
        """Home directory for the zone (in the context of the "init" mount namespace)
        """
        return self._zuf.zone_home_dir

    @property
    def env_variables(self) -> dict[str,str]:
        if self.api is None:
            raise ZoneAppsException("env_variables property: zone has not yet been started")
        return {} if self.api.environment is None else self.api.environment

    @property
    def dbus_router(self) -> ZoneDBusRouter|None:
        return self._dbus_router

    @property
    def with_x11(self) -> bool:
        if self._with_x11 is not None:
            return self._with_x11
        return self.zone_conf.get_option(config.ZoneOptionType.X11).enabled

    @with_x11.setter
    def with_x11(self, forced_with_x11:bool):
        self._with_x11=forced_with_x11

    def _start_zone_dbus(self):
        """Start the DBus session in the bubble"""
        syslog.syslog(syslog.LOG_DEBUG, f"{self.syslog_prefix}: starting DBUS")
        if self.api is None:
            raise ZoneAppsException("DBus start: zone has not yet been started")

        if self._fuse_socket is not None:
            # wait for the FUSE proxy to be listening
            counter=0
            while True:
                if os.path.exists(self._fuse_socket):
                    break
                counter+=1
                time.sleep(0.1)
                if counter==20:
                    syslog.syslog(syslog.LOG_DEBUG, f"FUSE proxy socket '{self._fuse_socket}' not found, XDG documents portal will not work properly")
                    break

        # (re)create XDG desktop directories
        self.api.start_process(["xdg-user-dirs-update", "--force"], ignore_status=True)

        # grab dbus-launch's stdout
        (tmpdir, tmpdir_bubble)=self.api.create_shared_tempory_directory()
        stdout_fname=f"{tmpdir.name}/stdout.fifo"
        os.mkfifo(stdout_fname, mode=0o777)
        ofd=os.open(stdout_fname, os.O_RDONLY | os.O_NONBLOCK)

        # remove the DISPLAY and WAYLAND_DISPLAY env. variables, dbus-launch does not like them
        env=self.api.environment
        if "DISPLAY" in env:
            del env["DISPLAY"]
        if "WAYLAND_DISPLAY" in env:
            del env["WAYLAND_DISPLAY"]

        args=["dbus-launch", "--sh-syntax", "--config-file", "/bubble/etc/dbus-session.conf"]
        pid=self.api.start_process(args, ignore_status=False, extra_env=env, child_stdout_file=f"{tmpdir_bubble}/stdout.fifo")
        dbus_env={}
        counter=0
        last_e=None
        launch_result=None
        while True:
            time.sleep(0.1)
            try:
                status=self.api.get_process_status(pid)
                if status is not None:
                    launch_result=os.read(ofd, 1024)

                    if launch_result:
                        launch_result=launch_result.decode()
                        socket_name=None
                        socket_path=None
                        bus_address=None
                        bus_pid=None

                        # parse launch_result to see if we got all at once
                        for line in launch_result.splitlines():
                            if line.startswith("DBUS_SESSION_BUS_ADDRESS="):
                                (_, path)=line.split("=", maxsplit=1)

                                # define the env. variable in the bubble
                                m=re.search("'([^']*)", path)
                                if m is None:
                                    raise ZoneAppsException(f"Could not parse dbus-launch output line {line}")
                                bus_address=m.group(1)

                                # get the host vision of the same path
                                m=re.search("/bubble/run/([^']*)", path)
                                if m is None:
                                    raise ZoneAppsException(f"Could not parse dbus-launch output line {line}")
                                (socket_path, _)=os.path.join(os.path.realpath(self.run_dir), m.group(1)).split(",")
                                socket_name=f"unix:path={os.path.realpath(self.run_dir)}/{m.group(1)}"

                            elif line.startswith("DBUS_SESSION_BUS_PID="):
                                (_, value)=line.split("=", maxsplit=1)
                                m=re.search("([0-9]*)", value)
                                if m is None:
                                    raise ZoneAppsException(f"Could not parse dbus-launch output line {line}")
                                bus_pid=m.group(1)

                        if socket_name is not None and bus_address is not None and bus_pid is not None:
                            self.api.declare_env_variable("DBUS_SESSION_BUS_ADDRESS", bus_address)
                            self._dbus_socket_path_in_host=socket_path
                            self.api.declare_env_variable("DBUS_SESSION_BUS_PID", bus_pid) # DBUS_SESSION_BUS_PID has no use outside of the bubble
                            dbus_env["DBUS_SESSION_BUS_ADDRESS"]=socket_name
                            break
            except Exception as e: # noqa: BLE001
                last_e=e
                syslog.syslog(syslog.LOG_DEBUG, f"{self.syslog_prefix}: error while starting DBUS daemon (will retry): {e}")
            counter+=1
            if counter>20:
                if last_e is None:
                    raise ZoneAppsException(f"{self.syslog_prefix}: dbus-launch did not return the expected data, got: '{launch_result}'")
                raise last_e
        self._dbus_env_in_host=dbus_env

    def _start_dbus_router(self, options:list[config.ZoneOption]):
        """Start a DBus router instance in its own bubble
        """
        if self._dbus_socket_path_in_host is None:
            raise ZoneAppsException("CODEBUG: self._dbus_socket_path_in_host should not be None")
        if self.api is None:
            raise ZoneAppsException("CODEBUG: zone has not yet been started")

        dbus_router_socket_path=os.path.join(self.run_dir, "dbus-router", "router.socket")
        self._dbus_router=ZoneDBusRouter(zone=self.zone_conf, options=options, logs_dir=self.logs_dir,
                                         zone_dbus_socket_path=self._dbus_socket_path_in_host,
                                         dbus_router_socket_path=dbus_router_socket_path, run_dir=os.path.dirname(self.run_dir))
        self._dbus_router.setup()
        self.api.declare_env_variable("DBUS_SESSION_BUS_ADDRESS", "unix:path=/bubble/run/dbus-router/router.socket")

    def compute_mount_points(self) -> set[nsbubble.MountPoint]:
        mounts=super().compute_mount_points()
        mounts.update(get_apps_generic_mount_points(self._z_infra.wayland_proxy_socket if self._z_infra is not None else None))
        script_dir=os.path.dirname(os.path.realpath(__file__))

        # home dir
        mounts.add(nsbubble.MountPoint(self._zuf.zone_home_dir, misc.get_user_home_dir(self._uid), readonly=False))

        # zone's MOUNT-POINTS option
        rev_mp:dict[str,str]={}
        mp_option=self.zone_conf.get_option(config.ZoneOptionType.MOUNT_POINTS)
        if mp_option.enabled:
            mp_option=config.StrStrDictOption.downcast(mp_option)
            for (mp_zone, mp_host) in mp_option.map.items():
                (mp_zone, *mode)=mp_zone.split(",", maxsplit=1)
                if not os.path.isabs(mp_zone):
                    mp_zone=os.path.join(self._zuf.zone_home_dir, mp_zone)
                ro=True
                if len(mode)==1 and mode[0]=="rw":
                    ro=False
                mounts.add(nsbubble.MountPoint(mp_host, mp_zone, readonly=ro))
                rev_mp[mp_zone]=mp_host

        # /etc/resolv.conf file
        if self._infra_dns_ip is not None:
            resolv_conf=f"{self.run_dir}/resolv.conf"
            with open(resolv_conf, "w") as fd:
                fd.write(f"nameserver {self._infra_dns_ip}\n")
                fd.close()
            mounts.add(nsbubble.MountPoint(resolv_conf, "/etc/resolv.conf"))

        # zone service
        if self._zone_service_socket is not None:
            mounts.add(nsbubble.MountPoint(self._zone_service_socket, "/bubble/run/padsi-zserv.sock", readonly=False))

        # CLI file
        mounts.add(nsbubble.MountPoint("/usr/share/padsi/padsi/cli/padsi-cli-zone", "/usr/bin/padsi-cli"))

        # PKI certificates
        pki_option=self.zone_conf.get_option(config.ZoneOptionType.PKI)
        if pki_option.enabled:
            pki_option=config.PKIOption.downcast(pki_option)
            certs_dir=os.path.join(self.tmp_dir, "certs")
            os.makedirs(certs_dir)
            all_certs_file=os.path.join(self.tmp_dir, "certs/ca-certificates.crt")

            # copy the ca-certificates.crt file which will be modified
            host_certs_dir="/etc/ssl/certs"
            host_all_certs_file=None
            try:
                host_all_certs_file=os.path.join(host_certs_dir, "ca-certificates.crt")
                shutil.copyfile(host_all_certs_file, all_certs_file)
            except Exception as e: # noqa: BLE001
                syslog.syslog(syslog.LOG_ERR, f"Could not copy {host_all_certs_file} in '{certs_dir}': {e}")

            for (name, data) in pki_option.ca_certs.items():
                fname=os.path.join(certs_dir, f"{name}.crt")
                try:
                    with open(fname, "wt") as fd:
                        fd.write(data)
                    with open(all_certs_file, "at") as fd:
                        fd.write(data)
                        fd.write("\n")

                except Exception as e: # noqa: BLE001
                    syslog.syslog(syslog.LOG_ERR, f"Could not create cert {name} in '{certs_dir}': {e}")

            # rehash
            proc=subprocess.run(["openssl", "rehash", certs_dir], capture_output=True, text=True, check=False)
            if proc.returncode!=0:
                syslog.syslog(syslog.LOG_ERR, f"Could not openssl rehash certs in '{certs_dir}': {proc.stderr}")

            # mount
            mounts.add(nsbubble.MountPoint(certs_dir, host_certs_dir))

        # PKCS11 library
        pkcs11_option=self.zone_conf.get_option(config.ZoneOptionType.PKCS11)
        if pkcs11_option.enabled:
            pkcs11_option=config.PKCS11Option.downcast(pkcs11_option)
            if pkcs11_option.driver_path is not None and \
                not pkcs11_option.driver_path.startswith("/usr") and not pkcs11_option.driver_path.startswith("/lib"):
                # FIXME: also add DLL dependencies (use 'ldd')
                mounts.add(nsbubble.MountPoint(pkcs11_option.driver_path, pkcs11_option.driver_path))

        # FIDO2 usage
        fido2_option=self.zone_conf.get_option(config.ZoneOptionType.FIDO2)
        if fido2_option.enabled:
            # programs need access to have access to /sys to perform udev enumration and /run/udev for hotplug detection
            # beyond access to /dev/hidraw*
            mounts.add(nsbubble.MountPoint("/sys", "/sys"))
            mounts.add(nsbubble.MountPoint("/run/udev", "/run/udev"))

            # access to the netlink host helper
            mounts.add(nsbubble.MountPoint(f"/run/user/{self._uid}/padsi-netlink.sock", "/bubble/run/padsi-netlink.sock", readonly=False))

            # set up LD_PRELOAD for the netlink shim
            shim_lib=os.path.realpath(os.path.join(script_dir, "..", "..", "bin", "netlink-shim.so"))
            if not os.path.isfile(shim_lib):
                raise ZoneAppsException(f"Netlink shim library '{shim_lib}' is missing")
            preload_file=os.path.join(self.tmp_dir, "netlink.preload")
            with open(preload_file, "wt") as fd:
                fd.write(f"{shim_lib}\n")
            mounts.add(nsbubble.MountPoint(preload_file, "/etc/ld.so.preload"))

        # printing
        print_option=self.zone_conf.get_option(config.ZoneOptionType.PRINT)
        if print_option.enabled:
            mounts.add(nsbubble.MountPoint("/etc/cups", "/etc/cups"))

        # policies directories for the programs for which policies can be defined
        factory=config.ProgramPoliciesFactory()
        for progname in factory.supported_programs:
            policies=factory.get_program_policies(progname)
            if policies is not None:
                for dirname in policies.get_directories():
                    if dirname[0]!="/":
                        syslog.syslog(syslog.LOG_WARNING, f"CODEBUG: {self.syslog_prefix}: writable directory '{dirname}' for {progname}'s policies should be absolute")
                    fdirname=dirname
                    if fdirname[-1]!="/":
                        fdirname+="/"
                    mounts.add(nsbubble.MountPoint(dirname, fdirname, readonly=False))

        # for the man program
        mounts.add(nsbubble.MountPoint("/etc/manpath.config", "/etc/manpath.config"))

        # share /etc/profile.d
        profile_option=self.zone_conf.get_option(config.ZoneOptionType.PROFILE)
        if profile_option.enabled:
            nmounts:set[nsbubble.MountPoint]=set()
            profile_option=config.StrSetOption.downcast(profile_option)
            for fname in profile_option.values:
                fpath=os.path.join("/etc/profile.d", fname)
                if os.path.exists(fpath):
                    nmounts.add(nsbubble.MountPoint(fpath, fpath))
                else:
                    syslog.syslog(syslog.LOG_WARNING, f"File '{fpath}' does not exist, ignored")
            if len(nmounts)>0:
                prof_dir=os.path.join(self.tmp_dir, "profile")
                os.makedirs(prof_dir)
                mounts.add(nsbubble.MountPoint("/etc/profile", "/etc/profile"))
                mounts.add(nsbubble.MountPoint(prof_dir, "/etc/profile.d"))
                mounts.update(nmounts)

        # give acces to java's configuration if it exists, like /etc/java-21-openjdk
        for fname in os.listdir("/etc"):
            if fname.startswith("java"):
                fpath=os.path.join("/etc", fname)
                mounts.add(nsbubble.MountPoint(fpath, fpath))

        return mounts

    @property
    def features(self) -> nsbubble.Features:
        bind_medias=self.zone_conf.get_option(config.ZoneOptionType.MASS_STORAGE).enabled
        with_drm=self.zone_conf.get_option(config.ZoneOptionType.DRM).enabled
        with_fuse=self.zone_conf.get_option(config.ZoneOptionType.FUSE).enabled
        with_mmedia=self.zone_conf.get_option(config.ZoneOptionType.MULTIMEDIA).enabled or self.zone_conf.get_option(config.ZoneOptionType.SCREEN_SHARE).enabled
        with_pulse=self.zone_conf.get_option(config.ZoneOptionType.PULSE_AUDIO).enabled
        with_pcscd=self.zone_conf.get_option(config.ZoneOptionType.PKCS11).enabled or \
            self.zone_conf.get_option(config.ZoneOptionType.GPG_CARD).enabled
        with_fido2=self.zone_conf.get_option(config.ZoneOptionType.FIDO2).enabled
        return nsbubble.Features(bind_x11=self.with_x11, with_multimedia=with_mmedia, with_pulseaudio=with_pulse, with_syslog=True, with_host_resolv=False,
                                   extra_env=self._extra_env, bind_medias=bind_medias,
                                   with_drm=with_drm, with_fuse=with_fuse, with_pcscd=with_pcscd,
                                   bind_dev=with_fido2,
                                   display_env={
                                        "WAYLAND_DISPLAY": "wayland-0"
                                   })

    def _apply_policies(self, mp_set:nsbubble.MountPointSet, zuf:ZoneUserFiles):
        factory=config.ProgramPoliciesFactory()

        # extra ROOT CA certificate for browsers
        if self._extra_root_cert is not None:
            for progname in factory.supported_browsers:
                syslog.syslog(syslog.LOG_DEBUG, f"{self.syslog_prefix}: adding extra CA cert. for '{progname}'")
                policies=factory.get_program_policies(progname)
                if policies is not None:
                    try:
                        policies.add_trusted_ca(mp_set, zuf.zone_home_dir, "Web redirection CA", self._extra_root_cert)
                    except Exception as e: # noqa: BLE001
                        syslog.syslog(syslog.LOG_ERR, f"{self.syslog_prefix}: failed to add Root CA to {progname}: {e}")

        pki_option=self.zone_conf.get_option(config.ZoneOptionType.PKI)
        if pki_option.enabled:
            pki_option=config.PKIOption.downcast(pki_option)
            for progname in factory.supported_browsers:
                policies=factory.get_program_policies(progname)
                if policies is not None:
                    for (nickname, ca_cert) in pki_option.ca_certs.items():
                        try:
                            syslog.syslog(syslog.LOG_DEBUG, f"{self.syslog_prefix}: adding trusted CA '{nickname}' for '{progname}'")
                            policies.add_trusted_ca(mp_set, zuf.zone_home_dir, nickname, ca_cert)
                        except Exception as e: # noqa: BLE001
                            syslog.syslog(syslog.LOG_ERR, f"{self.syslog_prefix}: failed to add trusted CA '{nickname}' to {progname}: {e}")

        pkcs11_option=self.zone_conf.get_option(config.ZoneOptionType.PKCS11)
        if pkcs11_option.enabled:
            pkcs11_option=config.PKCS11Option.downcast(pkcs11_option)
            for progname in factory.supported_browsers:
                syslog.syslog(syslog.LOG_DEBUG, f"{self.syslog_prefix}: adding PKCS#11 driver for '{progname}'")
                policies=factory.get_program_policies(progname)
                if policies is not None and pkcs11_option.driver_name is not None and pkcs11_option.driver_path is not None:
                    try:
                        policies.add_pkcs11_driver(mp_set, zuf.zone_home_dir, pkcs11_option.driver_name, pkcs11_option.driver_path)
                    except Exception as e: # noqa: BLE001
                        syslog.syslog(syslog.LOG_ERR, f"{self.syslog_prefix}: failed to add PKCS#11 driver '{pkcs11_option.driver_path}' to {progname}: {e}")

    def start(self):
        """Actually start the bubble
        """
        if self.with_x11:
            # run xlsclients to force XWayland to start if not yet done
            denv:nsbubble.DisplayEnvironment=nsbubble.get_display_env()
            if denv.x11_display is not None and denv.x11_auth is not None:
                cenv=os.environ.copy()
                cenv["DISPLAY"]=denv.x11_display
                cenv["XAUTHORITY"]=denv.x11_auth
                x=subprocess.run(["xlsclients"], env=cenv, capture_output=True, check=False)
                if x.returncode!=0:
                    syslog.syslog(syslog.LOG_WARNING, f"{self.syslog_prefix}: failed to force starting of XWayland: {x.stderr.decode()}")
            else:
                syslog.syslog(syslog.LOG_WARNING, f"{self.syslog_prefix}: failed to force starting of XWayland: determined DISPLAY={denv.x11_display}, XAUTHORITY={denv.x11_auth}")

        super().start()
        assert(self.bubble is not None)
        mp_set=self.bubble.mountpoint_set
        if mp_set is None:
            raise ZoneAppsException("CODEBUG: bubble's MountpointSet is None")
        self._apply_policies(mp_set, self._zuf)
        self._start_zone_dbus()

        router_enabled=False
        options:list[config.ZoneOption]=[
            self.zone_conf.get_option(config.ZoneOptionType.SCREEN_SAVER),
            self.zone_conf.get_option(config.ZoneOptionType.SCREEN_SHARE),
            self.zone_conf.get_option(config.ZoneOptionType.DESKTOP_NOTIFICATIONS)
        ]
        for option in options:
            if option.enabled:
                router_enabled=True
        if router_enabled:
            self._start_dbus_router(options)

        syslog.syslog(syslog.LOG_DEBUG, f"{self.syslog_prefix}: started")

    @property
    def dbus_env(self):
        if self.bubble is None:
            raise ZoneAppsException("dbus_env property: zone has not yet been started")
        return self._dbus_env_in_host

    def has_gui_processes(self) -> bool:
        """Tell if there are some processes in the zone which have a potential GUI
        """
        # This feature is not yet implemented because there is currently no reliable way to map which program
        # has a socket opened to the Wayland server or the X11 server as they are in different network namespaces.
        # Future work based on either LD_PRELOAD or eBPF to monitor sockets' usage might be able to bridge that gap.
        return True

    @classmethod
    def prepare_dirs(cls, gconf:config.Configuration, zone_name:str, vm_dir:str|None, uid:int, gid:int):
        # ensure the home directory for the user and the zone actually exists
        for dirname in [gconf.get_zone_user_home_dir(uid, zone_name)]:
            os.makedirs(dirname, exist_ok=True)
            os.chown(dirname, uid, gid)
            os.chmod(dirname, 0o700)

        # create directories to hold non tmp resources
        for name in ("applications", "home",  "icons",  "log", "VM"):
            path=os.path.join(gconf.var_dir, name)
            os.makedirs(path, mode=0o755, exist_ok=True)

        # create per user logs directory, per user, like "/var/padsi/log/<UID>/<zone name>"
        # and set the permissions and ownership accordingly
        logs_dir=gconf.get_zone_logs_dir(zone_name, uid)
        os.makedirs(logs_dir, mode=0o755, exist_ok=True)

        plogs_dir=os.path.dirname(logs_dir)
        try:
            # quick check
            if int(os.path.basename(plogs_dir))!=uid:
                raise ZoneAppsException()
        except Exception: # noqa: BLE001
            raise ZoneAppsException(f"CODEBUG: Logs dir '{logs_dir}' for UID {uid} should contain the UID of the user")
        os.chown(plogs_dir, uid, gid)
        os.chmod(plogs_dir, 0o700)

        os.chown(logs_dir, uid, gid)
        os.chmod(logs_dir, 0o700)

        # create VM directories
        if vm_dir is not None:
            os.makedirs(vm_dir, mode=0o755, exist_ok=True)
            staging=os.path.join(vm_dir, "staging")
            os.makedirs(staging, mode=0o755, exist_ok=True)
            os.chmod(logs_dir, 0o777)

            vmfiles=VMFiles(vm_dir, uid, gid)
            for dir in (vmfiles.get_zone_directory(zone_name),
                        vmfiles.staging_directory):
                os.makedirs(dir, mode=0o755, exist_ok=True)
                os.chown(dir, uid, gid)
                os.chmod(dir, 0o700)

def get_apps_generic_mount_points(wayland_proxy_socket:str|None) -> set[nsbubble.MountPoint]:
    script_dir=os.path.dirname(os.path.realpath(__file__))
    mounts={
        nsbubble.MountPoint(os.path.join(script_dir, "etc"), "/bubble/etc")
    }

    if wayland_proxy_socket is not None:
        # bind mount the Wayland proxy's socket
        mounts.add(nsbubble.MountPoint(wayland_proxy_socket, "/bubble/run/wayland-0", readonly=False))
    else:
        # bind mount the host's Wayland compositor's socket
        denv:nsbubble.DisplayEnvironment=nsbubble.get_display_env()
        if denv.runtime_dir and denv.wayland_display:
            mounts.add(nsbubble.MountPoint(os.path.join(denv.runtime_dir, denv.wayland_display), "/bubble/run/wayland-0", readonly=False))

    # extra mount points for some applications
    for romp in ("/etc/alternatives", "/etc/chromium.d", "/etc/gimp", "/etc/libreoffice", "/opt", "/var/lib/flatpak"):
        if os.path.isdir(romp):
            mounts.add(nsbubble.MountPoint(romp, romp))
    return mounts
