"""Checks that Windows programs are for the right processor and only need what every Windows 10 has.

usage: check-pe.py x64|arm64 FILE...
"""
import struct
import sys

MACHINES = {"x64": 0x8664, "arm64": 0xAA64}
# Part of Windows 10 1809 and later, in every edition with a desktop. The C runtime (api-ms-win-crt-*) is too;
# the Visual C++ runtime (vcruntime140.dll, msvcp140.dll) is not.
IN_WINDOWS = {
    "advapi32", "avrt", "bcrypt", "bcryptprimitives", "combase", "dbghelp", "dwmapi", "dxgi", "gdi32", "kernel32",
    "ntdll", "ole32", "oleacc", "oleaut32", "propsys", "setupapi", "shell32", "user32", "userenv", "uxtheme",
    "winhttp", "winmm", "ws2_32", "wtsapi32",
}


def check(path, arch):
    data = open(path, "rb").read()

    def number(fmt, at):
        return struct.unpack_from("<" + fmt, data, at)[0]

    header = number("I", 0x3C)
    if data[:2] != b"MZ" or data[header : header + 4] != b"PE\0\0":
        return ["not a Windows program"], []
    problems = []
    if number("H", header + 4) != MACHINES[arch]:
        problems.append(f"built for machine {number('H', header + 4):#x}, not {arch}")
    optional = header + 24
    flags = number("H", optional + 70)
    for bit, name in [(0x0040, "address space randomisation"), (0x0100, "no-execute data")]:
        if not flags & bit:
            problems.append(f"built without {name}")

    sections = []
    for i in range(number("H", header + 6)):
        at = optional + number("H", header + 20) + 40 * i
        size, address, raw_size, raw = struct.unpack_from("<IIII", data, at + 8)
        sections.append((address, max(size, raw_size), raw))

    def offset(address):
        return next(address - start + raw for start, size, raw in sections if start <= address < start + size)

    def text(address):
        at = offset(address)
        return data[at : data.index(b"\0", at)].decode("ascii")

    # Imports (directory 1, 20 bytes each, name at 12) and delayed imports (directory 13, 32 bytes, name at 4).
    names = []
    for directory, stride, name_at in [(1, 20, 12), (13, 32, 4)]:
        address = number("I", optional + 112 + 8 * directory)
        while address and number("I", offset(address) + name_at):
            names.append(text(number("I", offset(address) + name_at)))
            address += stride
    for name in names:
        stem = name.lower().removesuffix(".dll")
        if stem not in IN_WINDOWS and not stem.startswith("api-ms-win-"):
            problems.append(f"needs {name}, which isn't part of Windows")
    return problems, names


failed = False
for path in sys.argv[2:]:
    problems, names = check(path, sys.argv[1])
    print(f"{path}: {sys.argv[1]}, {len(names)} libraries, all part of Windows" if not problems else path)
    for problem in problems:
        failed = True
        print(f"  {problem}")
sys.exit(failed)
