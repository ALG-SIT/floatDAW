"""Run a Linux command and its children with only socket(AF_UNIX, ...) denied."""

import ctypes as C
import errno
import os
import platform
import socket
import sys


class Filter(C.Structure):
    _fields_ = [('code', C.c_ushort), ('jt', C.c_ubyte), ('jf', C.c_ubyte), ('k', C.c_uint)]


class Program(C.Structure):
    _fields_ = [('length', C.c_ushort), ('filters', C.POINTER(Filter))]


def main():
    machine = platform.machine()
    sys_socket = {'x86_64': 41, 'aarch64': 198}.get(machine)
    if sys.platform != 'linux' or sys.byteorder != 'little' or sys_socket is None:
        sys.exit(f'unsupported seccomp test platform: {sys.platform} {machine}')
    # Classic BPF. seccomp_data.nr at offset 0, low word of args[0] at 16.
    # Both false branches jump to ALLOW; socketpair is a different syscall.
    filters = (Filter * 6)(
        Filter(0x20, 0, 0, 0),
        Filter(0x15, 0, 3, sys_socket),
        Filter(0x20, 0, 0, 16),
        Filter(0x15, 0, 1, socket.AF_UNIX),
        Filter(0x06, 0, 0, 0x00050000 | errno.EPERM),
        Filter(0x06, 0, 0, 0x7fff0000),
    )
    program = Program(len(filters), filters)
    prctl = C.CDLL(None, use_errno=True).prctl
    # PR_SET_NO_NEW_PRIVS, then PR_SET_SECCOMP with SECCOMP_MODE_FILTER.
    if prctl(38, 1, 0, 0, 0) or prctl(22, 2, C.byref(program), 0, 0):
        raise OSError(C.get_errno(), os.strerror(C.get_errno()))
    os.execvp(sys.argv[1], sys.argv[1:])


if __name__ == '__main__':
    main()
