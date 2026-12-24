"""Run one benchmark under Windows job accounting (CPython, Windows x64)."""
import _winapi as win
import ctypes as c
import msvcrt
import os
import subprocess
import tempfile
from time import perf_counter, sleep

kernel = c.WinDLL('kernel32', use_last_error=True)
handle, dword, size = c.c_void_p, c.c_uint32, c.c_size_t


class Accounting(c.Structure):
    _fields_ = [('user', c.c_int64), ('system', c.c_int64), ('period', c.c_int64 * 2),
                ('faults', dword), ('total', dword), ('active', dword), ('terminated', dword)]


class Limits(c.Structure):
    # JOBOBJECT_EXTENDED_LIMIT_INFORMATION: basic limits, IO_COUNTERS, four SIZE_Ts.
    _fields_ = [('basic', c.c_uint64 * 8), ('io', c.c_uint64 * 6), ('process_limit', size),
                ('job_limit', size), ('peak_process', size), ('peak_job', size)]


def api(name, result, *args):
    fn = getattr(kernel, name)
    fn.argtypes, fn.restype = args, result
    return fn


create_job = api('CreateJobObjectW', handle, handle, c.c_wchar_p)
assign = api('AssignProcessToJobObject', c.c_int, handle, handle)
resume = api('ResumeThread', dword, handle)
query = api('QueryInformationJobObject', c.c_int, handle, dword, handle, dword, handle)
terminate = api('TerminateJobObject', c.c_int, handle, dword)


def run(cmd):
    """Start suspended: even short-lived workers count. No sampling interval or sum of peaks."""
    if c.sizeof(Limits) != 144 or c.sizeof(handle) != 8:
        raise RuntimeError('Requires 64-bit Windows')
    with tempfile.TemporaryFile() as output, open(os.devnull, 'rb') as stdin:
        si = subprocess.STARTUPINFO()
        si.dwFlags = win.STARTF_USESTDHANDLES
        si.hStdOutput = si.hStdError = msvcrt.get_osfhandle(output.fileno())
        si.hStdInput = msvcrt.get_osfhandle(stdin.fileno())
        si.lpAttributeList = {'handle_list': [si.hStdInput, si.hStdOutput]}
        for h in si.lpAttributeList['handle_list']:
            os.set_handle_inheritable(h, True)
        job = create_job(None, None)
        if not job:
            raise c.WinError(c.get_last_error())
        process = thread = None
        try:
            command = subprocess.list2cmdline(cmd)
            start = perf_counter()
            process, thread, _, _ = win.CreateProcess(str(cmd[0]), command, None, None, True,
                                                      4 | win.CREATE_NO_WINDOW, None, None, si)
            if not assign(job, process):
                code = c.get_last_error()
                win.TerminateProcess(process, 1)
                raise c.WinError(code)
            if resume(thread) == 0xffffffff:
                raise c.WinError(c.get_last_error())
            if win.WaitForSingleObject(process, 120000) != 0:
                raise TimeoutError(command)
            wall = perf_counter() - start
            output.seek(0)
            text = output.read()
            if win.GetExitCodeProcess(process):
                raise RuntimeError(f'{command}: {text[-1024:]!r}')
            cpu, limits = Accounting(), Limits()
            # Console helpers can outlive the CLI briefly. Wait for accounting
            # to settle after stopping the timer, before reading final peaks.
            deadline = perf_counter() + 3
            while True:
                if not query(job, 1, c.byref(cpu), c.sizeof(cpu), None):
                    raise c.WinError(c.get_last_error())
                if not cpu.active or perf_counter() >= deadline:
                    break
                sleep(0.01)
            if not query(job, 9, c.byref(limits), c.sizeof(limits), None):
                raise c.WinError(c.get_last_error())
            if cpu.active or not limits.peak_job:
                raise RuntimeError(f'Incomplete counters: active={cpu.active} total={cpu.total} peak={limits.peak_job} {text[:256]!r}')
            return text, dict(wall=wall, cpu=(cpu.user + cpu.system) / 1e7,
                              peakMiB=limits.peak_job / 2**20, processes=cpu.total)
        finally:
            terminate(job, 1)
            for h in (thread, process, job):
                if h:
                    win.CloseHandle(h)
