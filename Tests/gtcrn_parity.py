"""Compare the native CPU path with the official stream/onnx_models graph."""
import argparse
from pathlib import Path
import subprocess
import wave
import sys
import numpy as np
import onnxruntime as ort

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
from gtcrn_weights import pack


def reference(session, audio):
    padded = np.pad(audio, (256, 512))
    result = np.zeros_like(padded)
    taper = np.sin(np.arange(512) * np.pi / 512)
    states = [np.zeros(arg.shape, dtype=np.float32) for arg in session.get_inputs()[1:]]
    for pos in range(0, len(audio) + 256, 256):
        x = np.fft.rfft(padded[pos:pos + 512] * taper)
        mix = np.stack([x.real, x.imag], axis=-1).reshape(1, 257, 1, 2).astype(np.float32)
        output, *states = session.run(None, dict(zip((i.name for i in session.get_inputs()), [mix, *states])))
        y = output.reshape(257, 2)
        result[pos:pos + 512] += np.fft.irfft(y[:, 0] + 1j * y[:, 1]) * taper
    return result[256:256 + len(audio)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("onnx", type=Path)
    args = parser.parse_args()
    asset = ROOT / "Speech/Models/gtcrn.bin"
    assert pack(args.onnx) == asset.read_bytes()
    options = ort.SessionOptions()
    options.intra_op_num_threads = 1
    session = ort.InferenceSession(str(args.onnx), options, providers=["CPUExecutionProvider"])
    with wave.open(str(ROOT / "Speech/Diagnostics/es-simple.wav"), "rb") as f:
        x = np.frombuffer(f.readframes(f.getnframes()), dtype="<i2").astype(np.float32) / 32768
    noise = np.random.default_rng(156).normal(0, .02, x.shape).astype(np.float32)
    for audio in [x, (x + noise)[:-71], np.zeros(16000, np.float32)]:
        y = reference(session, audio)
        out = subprocess.check_output([args.binary.resolve(), asset], input=audio.tobytes(), cwd=ROOT)
        actual = np.frombuffer(out, dtype="<f4")
        diff = actual - y
        print("samples", len(y), "peak error", np.max(np.abs(diff)), "rms", np.sqrt(np.mean(diff**2)))
        assert np.max(np.abs(diff)) < 0.0001 and np.sqrt(np.mean(diff**2)) < 0.00001


if __name__ == "__main__":
    main()
