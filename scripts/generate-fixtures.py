"""Generate local test audio from synthesized stereo tones."""

import argparse
import math
import struct
import subprocess
import wave
from pathlib import Path


RATES = (44100, 48000, 88200, 96000, 176400, 192000)
METADATA = {"title": "Fixture title", "artist": "Fixture artist", "album": "Fixture album"}


def write_wave(path, rate, bits):
    with wave.open(str(path), "wb") as stream:
        stream.setparams((2, bits // 8, rate, 0, "NONE", "not compressed"))
        frames = bytearray()
        amplitude = (1 << (bits - 1)) / 7000
        for sample in range(rate * 3 // 2):
            for frequency in (277.1826, 349.2282):
                value = round(math.sin(2 * math.pi * frequency * sample / rate) * amplitude)
                frames.extend(value.to_bytes(bits // 8, "little", signed=True))
        stream.writeframes(frames)


def encode(ffmpeg, input_path, output_path, *options):
    subprocess.run(
        [ffmpeg, "-v", "error", "-y", "-i", str(input_path), *options, str(output_path)],
        check=True,
    )


def id3_frame(name, data):
    return name + struct.pack(">I", len(data)) + bytes(2) + data


def add_id3(input_path, output_path, little_endian, picture):
    frames = b"".join(
        id3_frame(key, b"\0" + METADATA[field].encode("ascii"))
        for key, field in ((b"TIT2", "title"), (b"TPE1", "artist"), (b"TALB", "album"))
    )
    frames += id3_frame(b"APIC", b"\0image/png\0\x03\0" + picture)
    size = len(frames)
    synchsafe = bytes((size >> shift) & 127 for shift in (21, 14, 7, 0))
    tag = b"ID3\x03\0\0" + synchsafe + frames
    order = "little" if little_endian else "big"
    chunk = b"ID3 " + len(tag).to_bytes(4, order) + tag + bytes(len(tag) % 2)
    container = bytearray(input_path.read_bytes())
    container[4:8] = (len(container) - 8 + len(chunk)).to_bytes(4, order)
    output_path.write_bytes(container + chunk)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--ffmpeg", default="ffmpeg")
    args = parser.parse_args()
    root = args.destination
    root.mkdir(parents=True, exist_ok=True)
    cover = Path(__file__).resolve().parents[1] / "src-tauri" / "icons" / "icon.png"

    for rate in RATES:
        for bits in (16, 24):
            write_wave(root / f"test-{rate}-{bits}.wav", rate, bits)
    metadata = [arg for key, value in METADATA.items() for arg in ("-metadata", f"{key}={value}")]
    artwork = ("-i", str(cover), "-map", "0:a", "-map", "1:v",
               "-c:v", "copy", "-disposition:v", "attached_pic")
    for bits in (16, 24):
        wave_file = root / f"test-48000-{bits}.wav"
        encode(args.ffmpeg, wave_file, root / f"lossless-{bits}.flac", *artwork,
               "-c:a", "flac", *metadata)
        encode(args.ffmpeg, wave_file, root / f"lossless-{bits}.m4a", *artwork,
               "-c:a", "alac", "-movflags", "+faststart", *metadata)
        encode(args.ffmpeg, wave_file, root / f"lossless-{bits}.aiff", "-c:a", f"pcm_s{bits}be")
    wave_file = root / "test-48000-16.wav"
    for extension, codec in (("mp3", "libmp3lame"), ("ogg", "libvorbis"), ("aac", "aac")):
        encode(args.ffmpeg, wave_file, root / f"lossy.{extension}", "-c:a", codec)
    encode(args.ffmpeg, wave_file, root / "aac-lc.m4a", *artwork,
           "-c:a", "aac", "-profile:a", "aac_low", *metadata)
    add_id3(wave_file, root / "tagged.wav", True, cover.read_bytes())
    add_id3(root / "lossless-16.aiff", root / "tagged.aiff", False, cover.read_bytes())


if __name__ == "__main__":
    main()
