# FUSE shim

This component ensures the FUSE filesystem can be used from within a Bubblewrap environment.

The FUSE library calls /usr/bin/fusermount or /usr/bin/fusermount3 which is (at least in a Debian system) setuid root,
but when Bubblewrap starts, il calls `prctl(PR_SET_NO_NEW_PRIVS)` which disables any privilege elevation
(refer to https://github.com/containers/bubblewrap/issues/378). The result is that FUSE does not
work properly.

This create contains:
- a 'fuse-relayd' process which listens for connections on a Unix socket and runs either
  'fusermount', 'fusermount3' or 'umount' depending on the request (as normal user)
- replacements for the fusermount, fusermount3 and umount programs with ones which uses that 'fuse-relayd' to actually call the real
  fusermount program
