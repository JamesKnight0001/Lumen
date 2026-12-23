"""Runs a windowed program on a Windows desktop of its own, which nobody sees."""
import ctypes
import os
import subprocess
import time
from ctypes import wintypes

GENERIC_ALL, CREATE_NO_WINDOW = 0x10000000, 0x08000000
WM_CLOSE, WM_COMMAND = 0x0010, 0x0111
DIALOG, IDOK, IDYES = "#32770", 1, 6


class StartupInfo(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("reserved", wintypes.LPWSTR), ("desktop", wintypes.LPWSTR),
                ("title", wintypes.LPWSTR), ("place", wintypes.DWORD * 8), ("show", wintypes.WORD),
                ("extra_size", wintypes.WORD), ("extra", ctypes.c_void_p), ("handles", wintypes.HANDLE * 3)]


class ProcessInfo(ctypes.Structure):
    _fields_ = [("process", wintypes.HANDLE), ("thread", wintypes.HANDLE),
                ("pid", wintypes.DWORD), ("tid", wintypes.DWORD)]


def _library():
    """user32 and kernel32 with the argument types that differ from int."""
    user, kernel = (ctypes.WinDLL(name, use_last_error=True) for name in ("user32", "kernel32"))
    handle, word = wintypes.HANDLE, wintypes.DWORD
    user.CreateDesktopW.restype = handle
    user.CreateDesktopW.argtypes = [wintypes.LPCWSTR, ctypes.c_void_p, ctypes.c_void_p, word, word, ctypes.c_void_p]
    user.CloseDesktop.argtypes = [handle]
    user.EnumDesktopWindows.argtypes = [handle, ctypes.c_void_p, wintypes.LPARAM]
    for name in ("GetWindowTextW", "GetClassNameW"):
        getattr(user, name).argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(word)]
    user.IsWindowVisible.argtypes = [wintypes.HWND]
    user.GetDlgItem.restype = wintypes.HWND
    user.GetDlgItem.argtypes = [wintypes.HWND, ctypes.c_int]
    user.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
    kernel.WaitForSingleObject.argtypes = [handle, word]
    kernel.GetExitCodeProcess.argtypes = [handle, ctypes.POINTER(word)]
    kernel.TerminateProcess.argtypes = [handle, wintypes.UINT]
    kernel.CloseHandle.argtypes = [handle]
    return user, kernel


def run(command, seconds=60):
    """Starts `command`, answers its dialogs with OK or Yes and closes its
    windows. Returns their titles in the order they came, and the exit code, or
    None if the program did not end."""
    user, kernel = _library()
    name = f"lumen_test_{os.getpid()}"
    desktop = user.CreateDesktopW(name, None, None, 0, GENERIC_ALL, None)
    if not desktop:
        raise OSError(f"no desktop for the test, error {ctypes.get_last_error()}")
    start, process = StartupInfo(desktop="WinSta0\\" + name), ProcessInfo()
    start.cb = ctypes.sizeof(start)
    try:
        line = ctypes.create_unicode_buffer(subprocess.list2cmdline(command))
        if not kernel.CreateProcessW(None, line, None, None, False, CREATE_NO_WINDOW, None, None,
                                     ctypes.byref(start), ctypes.byref(process)):
            raise OSError(f"cannot start {command[0]}, error {ctypes.get_last_error()}")
        titles, ages = [], {}
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline and kernel.WaitForSingleObject(process.process, 100):
            for window, title, kind in _windows(user, desktop, process.pid):
                ages[window] = ages.get(window, 0) + 1
                if ages[window] == 1 and title:
                    titles.append(title)
                if ages[window] == 3:  # it had time to paint and to run its timers
                    _finish(user, window, kind)
        ended = kernel.WaitForSingleObject(process.process, 0) == 0
        if not ended:
            kernel.TerminateProcess(process.process, 1)
            kernel.WaitForSingleObject(process.process, 5000)
        code = wintypes.DWORD()
        kernel.GetExitCodeProcess(process.process, ctypes.byref(code))
        kernel.CloseHandle(process.process)
        kernel.CloseHandle(process.thread)
        return titles, code.value if ended else None
    finally:
        user.CloseDesktop(desktop)


def _windows(user, desktop, pid):
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def each(window, _):
        owner = wintypes.DWORD()
        user.GetWindowThreadProcessId(window, ctypes.byref(owner))
        if owner.value == pid and user.IsWindowVisible(window):
            title, kind = ctypes.create_unicode_buffer(256), ctypes.create_unicode_buffer(256)
            user.GetWindowTextW(window, title, 256)
            user.GetClassNameW(window, kind, 256)
            found.append((window, title.value, kind.value))
        return True

    user.EnumDesktopWindows(desktop, ctypes.cast(each, ctypes.c_void_p), 0)
    return found


def _finish(user, window, kind):
    if kind == DIALOG:
        for button in (IDYES, IDOK):
            if user.GetDlgItem(window, button):
                user.PostMessageW(window, WM_COMMAND, button, 0)
                return
    user.PostMessageW(window, WM_CLOSE, 0, 0)
