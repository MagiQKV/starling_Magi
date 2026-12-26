"""PNG read exactly, with the standard library only: the pictures the game writes, for the scene suite's report
(tools/shader_scenes_report.py), which compares them pixel for pixel.

`decode` takes a whole, non-interlaced PNG of 8 or 16 bits per channel (grey, grey and alpha, RGB or RGBA: the
game's 8-bit screenshots and its 16-bit HDR ones) and refuses every way a file can be damaged, naming it: a chunk
running past the file, a bad CRC, an IHDR that is not the first chunk, short, repeated or of a method PNG doesn't
define, a missing IEND or bytes after it, and a compressed stream that is invalid, cut short, followed by more
bytes, or longer or shorter than the rows; it takes every format the frame-identity harness reads, its 16-bit HDR
pictures among them. The pixel rows (`unfilter`) and the 8-bit writer (`write_png`) are that harness's own
(tools/test_frame_identity_parity.py), shared by both tools."""
import struct
import sys
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from tools.test_frame_identity_parity import unfilter, write_png  # noqa: E402,F401

SIGNATURE = b"\x89PNG\r\n\x1a\n"
# PNG's colour types and the channels each holds (PNG 1.2, 4.1.1): grey, RGB, grey and alpha, RGBA.
CHANNELS = {0: 1, 2: 3, 4: 2, 6: 4}


class PngError(ValueError):
    """A picture these tools can't compare; the message says why."""


def decode(path, size=None):
    """(width, height, bytes per pixel, the decompressed filtered rows, (bit depth, colour type)) of a checked PNG.
    With `size` ([width, height]), a picture of another size is refused before its pixels are decompressed, which
    bounds the memory a picture takes."""
    data = Path(path).read_bytes()
    if data[:8] != SIGNATURE:
        raise PngError(f"{path}: not a PNG")
    pos, header, chunks, ended = 8, None, [], False
    while pos < len(data):
        if pos + 12 > len(data):
            raise PngError(f"{path}: a chunk header runs past the end of the file")
        length, kind = struct.unpack(">I4s", data[pos:pos + 8])
        end = pos + 8 + length
        if end + 4 > len(data):
            raise PngError(f"{path}: chunk {kind!r} runs past the end of the file")
        body = data[pos + 8:end]
        if struct.unpack(">I", data[end:end + 4])[0] != zlib.crc32(kind + body):
            raise PngError(f"{path}: chunk {kind!r} fails its CRC")
        if pos == 8 and kind != b"IHDR":
            raise PngError(f"{path}: the first chunk is {kind!r}, not IHDR")
        pos = end + 4
        if kind == b"IHDR":
            if header is not None:
                raise PngError(f"{path}: a second IHDR")
            if len(body) != 13:
                raise PngError(f"{path}: IHDR is {len(body)} bytes, not 13")
            header = struct.unpack(">IIBBBBB", body)
            if header[4] != 0 or header[5] != 0:
                raise PngError(f"{path}: IHDR compression method {header[4]} or filter method {header[5]} is not 0, "
                               "the only one PNG defines")
        elif kind == b"IDAT":
            chunks.append(body)
        elif kind == b"IEND":
            if body:
                raise PngError(f"{path}: IEND carries {len(body)} bytes; it must be empty")
            ended = True
            break
    if header is None:
        raise PngError(f"{path}: no IHDR")
    if not ended:
        raise PngError(f"{path}: no IEND: the file is cut short")
    if pos != len(data):
        raise PngError(f"{path}: {len(data) - pos} bytes after IEND")
    width, height, depth, colour, _, _, interlace = header
    if size is not None and [width, height] != list(size):
        raise PngError(f"{path}: {width}x{height}, the scene asks for {size[0]}x{size[1]}")
    if depth not in (8, 16) or colour not in CHANNELS or interlace:
        raise PngError(f"{path}: bit depth {depth}, colour type {colour}, interlace {interlace}: not a picture the "
                       "game writes")
    bpp = CHANNELS[colour] * depth // 8
    expected = (width * bpp + 1) * height
    stream = zlib.decompressobj()
    try:
        raw = stream.decompress(b"".join(chunks), expected + 1)
    except zlib.error as error:
        raise PngError(f"{path}: invalid image data ({error})") from None
    if not stream.eof:
        raise PngError(f"{path}: the image data is cut short or longer than its rows")
    if stream.unused_data or stream.unconsumed_tail:
        raise PngError(f"{path}: bytes after the image data's compressed stream")
    if len(raw) != expected:
        raise PngError(f"{path}: {len(raw)} bytes of rows, {expected} expected")
    stride = width * bpp + 1
    for y in range(height):
        if raw[y * stride] > 4:
            raise PngError(f"{path}: unknown filter type {raw[y * stride]}")
    return width, height, bpp, raw, (depth, colour)
