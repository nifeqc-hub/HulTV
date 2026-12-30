"""Run the Swift and Kotlin UDP/RTP extractors on identical TS datagrams."""
from pathlib import Path
import os
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
swift = (root / "Vendor/TVEngine/TVEngineKit/App/Core/TVEDirectStreamTransport.swift").read_text()
kotlin = (root / "Vendor/TVEngine/TVEngineAndroid/kotlin/tve/engine/core/TVEDirectStreamInputStream.kt").read_text()
progress = (root / "Vendor/TVEngine/TVEngineAndroid/kotlin/tve/engine/android/TVEAndroidAudioPreview.kt").read_text()
progress = progress[progress.index("internal class TVEPreviewProgress"):].split("\n}", 1)[0] + "\n}"
swift = swift[swift.index("    private static func extractTsPayload"):].split("\n    }", 1)[0] + "\n    }"
kotlin = kotlin[kotlin.index("        internal fun extractTsPayload"):].split("\n        }", 1)[0] + "\n        }"

# Make the M2TS prefix indistinguishable from the start of an RTP header.
cases = []
for prefix, suffix in [(0, 0), (4, 0), (0, 16), (0, 20), (4, 16)]:
    unit = bytes([0x80, 33, 0, 1])[:prefix] + b"\x47\x01\x00\x10" + bytes(184 + suffix)
    for count in (1, 7):
        ts = unit * count
        rtp = bytes([0x80, 33]) + bytes(10)
        # Padding, extension and one CSRC.
        extended = bytes([0xb1, 33]) + bytes(14) + bytes([0, 0, 0, 1]) + bytes(4)
        for expect in (True, False):
            cases.extend([(expect, ts, ts), (expect, rtp + ts, ts),
                          (expect, extended + ts + b"\0\0\0\x04", ts)])
cases.extend([(True, b"\x90" + bytes(12), None), (True, b"\xa0" + bytes(16), None)])

with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp)
    for i, (_, packet, _) in enumerate(cases):
        (path / str(i)).write_bytes(packet)
    flags = ",".join(str(expect).lower() for expect, _, _ in cases)
    (path / "main.swift").write_text("import Foundation\nenum Probe {\n" + swift + """
    static func run(_ flags: [Bool]) throws {
        for (index, flag) in flags.enumerated() {
            let data = try Data(contentsOf: URL(fileURLWithPath: String(index)))
            let result = [UInt8](data).withUnsafeBufferPointer {
                extractTsPayload(from: $0, expectRtp: flag)
            }
            try result?.write(to: URL(fileURLWithPath: "swift-\\(index)"))
        }
    }
}
try Probe.run([""" + flags + "])\n")
    (path / "Probe.kt").write_text("import java.io.File\n" + kotlin + "\n" + progress + """
fun main() {
    val state = TVEPreviewProgress()
    check(state.ready(0L))
    check(state.completed(41uL))
    check(!state.completed(41uL, true) && !state.completed(40uL, true))
    check(state.cursor == 41uL)
    state.failed(42uL, 0L)
    check(state.cursor == 41uL && state.recovering)
    check(!state.ready(124_999_999L) && state.ready(125_000_000L))
    state.failed(42uL, 125_000_000L)
    check(state.cursor == 42uL && !state.ready(374_999_999L))
    state.completed(43uL)
    check(state.cursor == 43uL && state.ready(375_000_000L) && !state.recovering)
    repeat(20) { state.failed(44uL + it.toULong(), 0L) }
    check(!state.ready(1_999_999_999L) && state.ready(2_000_000_000L))
    check(state.completed(64uL))
    check(state.cursor == 64uL && state.ready(0L))
    repeat(10) { check(state.completed(65uL + it.toULong(), true)) }
    check(!state.completed(75uL, true) && state.cursor == 75uL)
    check(state.completed(76uL) && state.completed(77uL, true))
    println("PASS Kotlin preview cursor recovery, retry cap and bounded continuations")
    listOf(""" + flags + """).forEachIndexed { index, flag ->
        val data = File(index.toString()).readBytes()
        extractTsPayload(data, data.size, flag)?.let { (start, size) ->
            File("kotlin-$index").writeBytes(data.copyOfRange(start, start + size))
        }
    }
}
""")
    tools = Path.home() / "Library/Developer/TVLCore/toolchains"
    env = os.environ.copy()
    java = sorted(tools.glob("jdk-*/Contents/Home"))
    if java:
        env.setdefault("JAVA_HOME", str(java[-1]))
        env["PATH"] = env["JAVA_HOME"] + "/bin:" + env["PATH"]
    compiler = tools / "kotlinc/bin/kotlinc"
    for command in [["swift", "main.swift"],
                    [str(compiler) if compiler.exists() else "kotlinc", "Probe.kt", "-include-runtime", "-d", "probe.jar"],
                    ["java", "-jar", "probe.jar"]]:
        subprocess.run(command, cwd=path, env=env, check=True)
    for platform in ("swift", "kotlin"):
        for i, (_, _, expected) in enumerate(cases):
            result = path / f"{platform}-{i}"
            actual = result.read_bytes() if result.exists() else None
            assert actual == expected, (platform, i)
        print(f"PASS {platform}: {len(cases)} datagrams")
