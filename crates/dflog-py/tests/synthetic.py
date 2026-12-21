"""Small logs built by hand, for what the SITL corpus lacks.

`file_log()` holds FILE records: pieces of files the autopilot stored in
the log, 64 bytes a record. ArduPilot stores them when the vehicle arms,
and the corpus vehicles never armed. One file is binary, with high bytes
and zeros that text decoding would change; one is text.
"""
import struct

HEAD = b"\xa3\x95"
FMT_TYPE = 128
FILE_TYPE = 202

BINARY_FILE = bytes((i * 37 + 200) % 256 for i in range(150))
TEXT_FILE = b"UARTV1\nSERIAL0 TX=0 RX=0\n"


def fmt(type_id, length, name, fmt_chars, labels):
    payload = struct.pack("<BB4s16s64s", type_id, length, name, fmt_chars, labels)
    return HEAD + bytes([FMT_TYPE]) + payload


def file_records(name, contents):
    """One FILE record per 64 bytes; the last one is zero-filled."""
    out = b""
    for offset in range(0, len(contents), 64):
        chunk = contents[offset:offset + 64]
        out += HEAD + bytes([FILE_TYPE])
        out += struct.pack("<16sIB64s", name, offset, len(chunk), chunk)
    return out


def file_log():
    return (
        fmt(FMT_TYPE, 89, b"FMT", b"BBnNZ", b"Type,Length,Name,Format,Columns")
        + fmt(FILE_TYPE, 88, b"FILE", b"NIBZ", b"FileName,Offset,Length,Data")
        + file_records(b"@SYS/blob.bin", BINARY_FILE)
        + file_records(b"@SYS/uarts.txt", TEXT_FILE)
    )


def stored_file(messages, name):
    """A file's contents, put together from its FILE messages."""
    return b"".join(m["Data"][:m["Length"]] for m in messages if m["FileName"] == name)
