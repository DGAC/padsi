#!/usr/bin/python3

#
# Copyright (c) 2025 Vivien Malerba <vivien.malerba@aviation-civile.gouv.fr>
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

import argparse
import datetime
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
from typing import ClassVar

parser=argparse.ArgumentParser()
parser.add_argument("action", type=str, help="What to do: 'report' or 'list'")
parser.add_argument("logfile", type=str, help="Logfile to analyse")
parser.add_argument("--prefix", type=str, help="Prefix of the file to generate (extension is appended), defaults to 'dbus-analyzed', use '-' for stdout")
parser.add_argument("--format", type=str, help="Output file format ('pdf', 'png' or 'svg')")
parser.add_argument("--since", type=str, help="Consider only log events after the specified time stamp like 20250526-01:02:03 or starting at specified time chunk")
parser.add_argument("--until", type=str, help="Consider only log events before the specified time stamp like 20250526-01:02:03 or ending at specified time chunk")
parser.add_argument("--debug", action="store_true", help="Keep a copy of the UML file as 'debug.uml'")
args=parser.parse_args()

class LogVizException(Exception):
    pass

class LogViz:
    logs_date_format="%Y-%m-%dT%H:%M:%S.%f%z"
    user_date_format="%Y-%m-%dT%H:%M:%S"
    color_levels: ClassVar[dict[str,str]]={
        "DEBUG": "#b0b0b0",
        "INFO": "#1be39d",
        "WARNING": "#f27949",
        "ERROR": "#eeaaaa"
    }

    @staticmethod
    def _method_type_to_str(msg_type: int) -> str:
        match msg_type:
            case 1:
                return "CALL"
            case 2:
                return "REPLY"
            case 3:
                return "REPLY_ERROR"
            case 4:
                return "SIGNAL"
            case _:
                return "???"

    def __init__(self, log_file:str, debug:bool=False):
        self._log_file=log_file
        self._debug=debug
        if self._debug:
            shutil.copyfile(self._log_file, "debug.logs.json")
        self._wrap_to=40
        self._timestamps:list[int]=[]
        self._analyse_timestamps()
        self._reset_analysis()

    def _reset_analysis(self):
        self._events:dict[float,list[str]]={}
        self._participants:set[str]={"default_dbus", "RT"} # in their UML representation

    @property
    def empty(self) -> bool:
        return len(self._timestamps)==0 if self._timestamps is not None else True

    def _analyse_timestamps(self):
        """Analyse timestamps rounded to seconds"""
        index=0
        last_ts=0
        int_list:list[int]=[]
        with open(self._log_file, "rt") as fd:
            for line in fd:
                index+=1
                line=line.strip()
                if not line:
                    continue
                try:
                    data=json.loads(line)
                    ts=data.get("timestamp")
                    try:
                        ts=int(datetime.datetime.strptime(ts, LogViz.logs_date_format).timestamp())
                    except Exception: # noqa: BLE001
                        print(f"Ignoring malformed timestamp '{ts}'", file=sys.stderr)
                        continue

                    if ts!=last_ts:
                        int_list.append(ts)
                        last_ts=ts
                except Exception as e: # noqa: BLE001
                    raise LogVizException(f"Invalid log line @{index} {line}: {e}")
        self._timestamps=int_list

    @staticmethod
    def _escape_chars(data:str|None) -> str:
        if data is None:
            return ""
        data=data.strip()
        data.replace("#", "&#35;")
        data.replace("~", "&#126;")
        data=data.replace("org.freedesktop.DBus", "..Dbus")
        data=data.replace("/org/freedesktop/DBus", "//Dbus")
        return data

    @staticmethod
    def _message_contents(data:dict[str,str], color:str) -> str:
        contents=data.get("contents")
        if contents is None:
            return ""
        mod=False
        if re.match('.*[^a-zA-Z0-9 \\(\\)\\{\\}\\[\\]=/:,\'\\._+-]+.*', contents):
            contents=re.sub('[^a-zA-Z0-9 \\(\\)\\{\\}\\[\\]=/:,\'\\._+-]', "¤", contents)
            mod=True
        cutlen=60
        maxlen=600

        if len(contents)>cutlen:
            contents=f"\\n<color:{color}>".join(textwrap.wrap(contents[:cutlen*5], cutlen))
            if len(contents)>maxlen:
                contents=contents[:maxlen]
        prefix=f"\\n<color:{color}>&#126;"
        return f"{prefix}{contents}" if mod else f"\\n<color:{color}>{contents}"

    @staticmethod
    def _msg_color(msg: str) -> str:
        if "CALL" in msg:
            return "#black"
        if "REPLY_ERROR" in msg:
            return "#red"
        if "REPLY" in msg:
            return "#blue"
        return"#green"

    def _analyse(self, min_ts:int, max_ts:int):
        self._reset_analysis()
        index=0
        last_ts=0
        with open(self._log_file, "rt") as fd:
            for line in fd:
                line=line.strip()
                if not line:
                    continue
                index+=1
                try:
                    data=json.loads(line)
                    ts=data.get("timestamp")
                    try:
                        ts=int(datetime.datetime.strptime(ts, LogViz.logs_date_format).timestamp())
                    except Exception: # noqa: BLE001,S112
                        continue
                    if ts<min_ts:
                        continue
                    if ts>max_ts:
                        break

                    proto=data.get("proto")
                    events:list[str]|None=None
                    match proto:
                        case "remote-connect":
                            dest=data.get("to")
                            obj=self._get_participant_uml(dest)
                            hum=self._get_participant_hum(obj)
                            events=[f"rnote over RT: connecting to {hum}"]
                            self._participants.add(obj)

                        case "remote-authenticated":
                            dest=data.get("to")
                            obj=self._get_participant_uml(dest)
                            events=[f"rnote over {obj}: authenticated"]

                        case "say-hello":
                            dest=data.get("remote")
                            events=["group say Hello()"]

                        case "hello-reply":
                            name=data.get("bus_name")
                            if name is None:
                                color=LogViz.color_levels.get("ERROR")
                                events=[f"rnote over RT {color}: Hello reply did not provide a D-Bus name"]
                            else:
                                events=[f"note over RT: assigned D-Bus name: {name}"]
                            events.append("end")

                        case "client-connected":
                            events=["rnote over RT: new client connected"]

                        case "client-authenticated":
                            clid=data.get("client")
                            obj=self._get_participant_uml(clid)
                            self._participants.add(obj)
                            events=[
                                f"rnote over RT: authenticated {clid}",
                                f"create {obj} as \"{clid}\"",
                                f"RT -[#00000000]-> {obj}:"
                            ]

                        case "client-disconnected":
                            clid=data.get("client")
                            obj=self._get_participant_uml(clid)
                            events=[
                                f"RT -[#00000000]-> {obj} !!:",
                                f"destroy {obj}"
                            ]
                            error=data.get("error")
                            if error is not None:
                                extra="\\n".join(textwrap.wrap(error, self._wrap_to))
                                events.append(f"rnote over {obj} #f27e7e: {extra}")

                        case "received-from-client":
                            clid=data.get("client")
                            obj=self._get_participant_uml(clid)
                            msg=LogViz._escape_chars(data.get("msg"))
                            color=LogViz._msg_color(msg)
                            contents=LogViz._message_contents(data, color)
                            events=[f"{obj} -[{color}]> RT: <color:{color}>{msg}{contents}"]

                        case "received-from-remote":
                            remote=data.get("remote")
                            obj=self._get_participant_uml(remote)
                            msg=LogViz._escape_chars(data.get("msg"))
                            color=LogViz._msg_color(msg)
                            contents=LogViz._message_contents(data, color)
                            events=[f"{obj} -[{color}]> RT: <color:{color}>{msg}{contents}"]

                        case "comm-error":
                            clid=data.get("client")
                            obj=self._get_participant_uml(clid)
                            error=data.get("error")
                            extra="\\n".join(textwrap.wrap(error, self._wrap_to))
                            events=[f"rnote over {obj} #f27e7e: {extra}"]

                        case "send-to-remote":
                            remote=data.get("remote")
                            obj=self._get_participant_uml(remote)
                            msg=LogViz._escape_chars(data.get("msg"))
                            color=LogViz._msg_color(msg)
                            contents=LogViz._message_contents(data, color)
                            events=[f"RT -[{color}]> {obj}: <color:{color}>{msg}{contents}"]

                        case "send-to-client":
                            clid=data.get("client")
                            obj=self._get_participant_uml(clid)
                            msg=LogViz._escape_chars(data.get("msg"))
                            color=LogViz._msg_color(msg)
                            contents=LogViz._message_contents(data, color)
                            events=[f"RT -[{color}]> {obj}: <color:{color}>{msg}{contents}"]

                        case "routing":
                            msg_serial=data.get("msg_id")
                            dest=data.get("routing_to")
                            obj=self._get_participant_uml(dest)
                            hum=self._get_participant_hum(obj)
                            events=[f"hnote over RT: routing #{msg_serial} to {hum}"]

                        case None:
                            err=data.get("error")
                            if err is not None:
                                color=LogViz.color_levels.get("ERROR")
                                assert(color)
                                err_msg=LogViz._escape_chars(data.get("message"))
                                err_msg="" if err_msg is None else err_msg+": "
                                msg_id=data.get("msg_id")
                                msg_id="" if msg_id is None else f"&#35;{msg_id} "
                                remote=data.get("remote", data.get("client", "RT"))
                                obj=self._get_participant_uml(remote)
                                events=[f"rnote over {obj} {color}: {msg_id}{err_msg}{err}"]
                            # color=LogViz.color_levels.get(level, LogViz.color_levels.get("ERROR"))
                            # if text is None:
                            #     events=[f"rnote over RT {color}: Unhandled None context without 'text' attribute"]
                            # else:
                            #     text="\\n".join(textwrap.wrap(text, self._wrap_to*2))
                            #     events=[f"rnote over RT {color}: {text}"]

                        case _:
                            color=LogViz.color_levels.get("ERROR")
                            events=[f"rnote over RT {color}: Unhandled context {proto}"]

                    if events is not None:
                        if ts!=last_ts:
                            tsstr=datetime.datetime.fromtimestamp(ts, tz=datetime.UTC).strftime(LogViz.user_date_format)
                            events=[f"== {tsstr} =="]+events
                            last_ts=ts

                        if ts in self._events:
                            self._events[ts]+=events
                        else:
                            self._events[ts]=events

                except Exception as e: # noqa: BLE001
                    raise LogVizException(f"Invalid log line @{index} {line}: {e}")

    def _get_participant_hum(self, id:str):
        match id:
            case "RT":
                return "D-Bus router"
            case "default_dbus":
                return "Session D-Bus server"
            case "other_dbus":
                return "Host D-Bus server"
        return  id

    def _get_participant_uml(self, id:str) -> str:
        return id.replace("-", "_")

    def create_report(self, since:str|None=None, until:str|None=None, out_prefix:str|None=None, format:str|None=None):
        if format is None:
            format="pdf"
        to_stdout=out_prefix=="-"
        multi_pages=format=="pdf" and not to_stdout
        print("Analysing log file")
        (min_ts,max_ts)=self._compute_ts_range(since, until)
        self._analyse(min_ts, max_ts)
        with tempfile.TemporaryDirectory() as tmp_dir:
            # create UML file
            print("Creating PlantUML file")
            uml_file=os.path.join(tmp_dir, "data.uml")
            with open(uml_file, "wt") as fd:
                fd.write("""@startuml
                skinparam shadowing false

                hide footbox
                footer Page %page% of %lastpage%

                skinparam sequence {
                    ArrowColor #444444
                    ArrowThickness 1.5

                    DividerBackgroundColor transparent
                    DividerBorderColor #AAAAAA
                    DividerBorderThickness 1
                    DividerFontColor #555555

                    LifeLineBorderColor #888888
                    LifeLineBackgroundColor #F8F8F8
                    ParticipantBorderColor #7daeff
                    ParticipantBackgroundColor #9fc4ff
                    ParticipantFontColor #222222

                    GroupBorderThickness 1
                    GroupBorderColor #d995ff
                    GroupBackgroundColor #FAFAFA
                    GroupHeaderBackgroundColor #E5E5E5
                    GroupHeaderFontColor #333333
                    GroupBodyBackgroundColor #faf1ff
                }
                skinparam note {
                    BorderColor #e9d396
                    BackgroundColor #e9d396
                    FontColor #222222
                }
                \n""")

                for p in ("default_dbus", "RT", "other_dbus"):
                    if p in self._participants:
                        fd.write(f"participant {p} as \"{self._get_participant_hum(p)}\"\n")

                # fd.write("participant zone_dbus as \"Zone D-Bus\"\n")
                # fd.write("participant RT as \"D-Bus router\"\n")

                counter=0
                for evlist in self._events.values():
                    for entry in evlist:
                        if multi_pages:
                            counter+=1
                            if counter>50:
                                fd.write("\nnewpage\n\n")
                                counter=1
                        fd.write(entry+"\n")
                    fd.write("\n")
                fd.write("@enduml\n")
                fd.flush()

            #input(f"PlantUML: {uml_file} , PRESS ENTER")
            print("Calling the PlantUML tool")
            proc=subprocess.run(["plantuml", f"-t{format}", uml_file], capture_output=True, text=True, check=False)
            if self._debug:
                shutil.copyfile(uml_file, "debug.plantuml")

            if proc.returncode==0:
                res_file=uml_file[:-3]+format
                if to_stdout:
                    # print to stdout
                    with open(res_file, "rb") as fd:
                        chunk=1024*1024
                        while True:
                            bytes_read=fd.read(chunk)
                            os.write(sys.stdout.fileno(), bytes_read)
                            if len(bytes_read)<chunk:
                                break
                else:
                    out_file=f"{out_prefix}.{format}"
                    if multi_pages:
                        # contatenate all the files into one
                        print(f"Concatenating files into '{out_file}'")
                        files=[os.path.join(tmp_dir, fname) for fname in os.listdir(tmp_dir) if fname.endswith(format)]
                        files.sort()
                        args=["pdfunite"]+files+[out_file]
                        proc=subprocess.run(args, capture_output=True, check=False)
                        if proc.returncode!=0:
                            raise LogVizException(f"Error: {proc.stderr if proc.stderr else proc.stdout}")
                        print(f"Created {out_file}")
                    else:
                        shutil.move(res_file, out_file)
                        print(f"Created {out_file}")
            else:
                raise LogVizException(f"{proc.stderr if proc.stderr else proc.stdout}")

    def _compute_ts_range(self, since:str|None=None, until:str|None=None) -> tuple[int,int]:
        """Get the minimum and maximum timestamps of the logs, taking into account the
        specified since and until arguments
        Raise an exception if there is no log
        """
        if self.empty:
            raise LogVizException("No log event")
        if since is not None:
            try:
                min_ts=int(since)
            except ValueError:
                ts=datetime.datetime.strptime(since, LogViz.user_date_format).replace(tzinfo=datetime.UTC)
                min_ts=int(ts.timestamp())
        else:
            min_ts=self._timestamps[0]

        if until is not None:
            try:
                max_ts=int(until)
            except ValueError:
                ts=datetime.datetime.strptime(until, LogViz.user_date_format).replace(tzinfo=datetime.UTC)
                max_ts=int(ts.timestamp())
        else:
            max_ts=self._timestamps[-1]


        if min_ts>max_ts:
            raise LogVizException("Invalid since and until specifications")
        return (min_ts, max_ts)

    def list_timestamps(self, since:str|None=None, until:str|None=None, out_prefix:str|None=None):
        (min_ts,max_ts)=self._compute_ts_range(since, until)
        if out_prefix=="-":
            for ts in self._timestamps:
                if ts>=min_ts and ts<=max_ts:
                    tsstr=datetime.datetime.fromtimestamp(ts, tz=datetime.UTC).strftime(LogViz.user_date_format)
                    print(f"{tsstr}")
        else:
            with open(f"{out_prefix}.txt", "wt") as fd:
                for ts in self._timestamps:
                    if ts>=min_ts and ts<=max_ts:
                        tsstr=datetime.datetime.fromtimestamp(ts, tz=datetime.UTC).strftime(LogViz.user_date_format)
                        fd.write(f"{tsstr}\n")
            print(f"Created {out_prefix}")

if __name__=="__main__":
    try:
        v=LogViz(args.logfile, debug=args.debug)
        out_prefix="dbus-analyzed" if not args.prefix else args.prefix
        out_prefix=re.sub(r'[^a-zA-Z0-9 _-]', "_", out_prefix)
        match args.action:
            case "list":
                v.list_timestamps(since=args.since, until=args.until, out_prefix=out_prefix)
            case "report":
                v.create_report(since=args.since, until=args.until, out_prefix=out_prefix, format=args.format)
            case _:
                raise LogVizException(f"Unknown action '{args.action}'")
    except Exception as e: # noqa: BLE001
        print(f"Error: {e}", file=sys.stderr)
        sys.exit(1)
