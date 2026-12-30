"""Feed real compressed packets through the Apple speech tap on a Mac."""
from pathlib import Path
import json
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
host = root / 'Tests/SpeechPacketHost.py'
context = {'__file__': str(host)}
exec(host.read_text().split('with tempfile.TemporaryDirectory()')[0], context)
probe = context['probe'].split('private let pipe = SpeechPipe(')[0]
probe = probe.replace('CaptionDiagnostics.shared.samples.append(start)', '''
        if (0..<Int(pcm.frameLength)).contains(where: { abs(samples[$0 * Int(pcm.format.channelCount)]) > 0.0001 }) {
            CaptionDiagnostics.shared.samples.append(start)
        }''')
probe += r'''
@MainActor func verify(_ name: String, _ format: CMFormatDescription?, _ samples: Int64, _ rate: Int32 = 48000) {
    guard let format else { print("no format", name); failed += 1; return }
    trace.samples.removeAll()
    trace.events.removeAll()
    trace.failures = 0
    let pipe = SpeechPipe(language: "en", route: nil, timedPhrases: true, lookahead: 10,
                          prerollMs: 0, measure: false, deliver: { _, _, _, _, _ in },
                          failure: { trace.failures += 1 })
    let packetLines = try! String(contentsOfFile: CommandLine.arguments[1] + "/" + name, encoding: .utf8)
    var pts = CMTime.zero
    for line in packetLines.split(separator: "\n") {
        let data = Data(base64Encoded: String(line))!
        let duration = CMTime(value: samples, timescale: rate)
        let packet = TVEAudioTapPacket(sessionID: 10, sourceRevision: 2, renderPTS: pts,
            duration: duration, ptsSeconds: pts.seconds, durationSeconds: duration.seconds,
            sampleRate: UInt32(rate), channels: 2, codecFourCC: CMFormatDescriptionGetMediaSubType(format),
            formatDescription: format, data: data)
        pipe.submit(packet, preview: true)
        pipe.submit(packet, preview: false)
        pts = pts + duration
    }
    SpeechPipe.flush()
    pipe.stop()
    SpeechPipe.flush()
    let ascending = zip(trace.samples, trace.samples.dropFirst()).allSatisfy { $0 < $1 }
    let ok = trace.failures == 0 && trace.samples.count >= packetLines.split(separator: "\n").count - 2 && ascending
    print(ok ? "PASS" : "FAIL", name, trace.samples.count, trace.events.first?["reason"] ?? "-", trace.events.first?["code"] ?? "-")
    if !ok { failed += 1 }
}
var failed = 0
verify("aac", [UInt8(0x11), 0x90].withUnsafeBufferPointer { tve_owned_copy_aac_format($0.baseAddress, 2, 48000, 2) }, 1024)
verify("mp2", tve_owned_copy_mp2_format(48000, 2), 1152)
verify("mp3", tve_owned_copy_mp3_format(48000, 2), 1152)
verify("ac3", tve_owned_copy_ac3_format(48000, 2), 1536)
verify("eac3", tve_owned_copy_eac3_format(48000, 2), 1536)
verify("opus", tve_owned_copy_opus_format(48000, 2), 960)
verify("opus40", tve_owned_copy_opus_format(48000, 2), 1920)
verify("opus10", tve_owned_copy_opus_format(48000, 2), 480)
verify("opus2.5", tve_owned_copy_opus_format(48000, 2), 120)
verify("opus5", tve_owned_copy_opus_format(48000, 2), 240)
verify("opus60", tve_owned_copy_opus_format(48000, 2), 2880)
verify("mp3low", tve_owned_copy_mp3_format(24000, 2), 576, 24000)
exit(failed == 0 ? 0 : 1)
'''
import base64
import shutil
with tempfile.TemporaryDirectory() as temp:
    work = Path(temp)
    for codec, encoder in [('aac', 'aac'), ('mp2','mp2'), ('mp3','libmp3lame'), ('ac3','ac3'),
                           ('eac3','eac3'), ('opus','libopus'), ('opus40','libopus'), ('opus10','libopus'),
                           ('opus2.5','libopus'), ('opus5','libopus'), ('opus60','libopus'), ('mp3low','libmp3lame')]:
        media = work / (codec + '.mka')
        subprocess.run([shutil.which('ffmpeg'), '-loglevel', 'error', '-f', 'lavfi', '-i',
                        f'sine=frequency=440:sample_rate={24000 if codec == "mp3low" else 48000}:duration=0.6', '-ac', '2',
                        '-c:a', encoder, *(['-frame_duration', codec[4:]] if codec.startswith('opus') and codec[4:] else []), str(media)], check=True)
        packets = json.loads(subprocess.check_output([shutil.which('ffprobe'), '-loglevel', 'error',
            '-show_packets', '-show_data', '-of', 'json', str(media)]))['packets']
        with (work / codec).open('w') as out:
            for pkt in packets:
                data = bytes.fromhex(''.join(line[10:49] for line in pkt['data'].splitlines() if line))
                assert len(data) == int(pkt['size'])
                print(base64.b64encode(data).decode(), file=out)
    bridge = root / 'Vendor/TVEngine/TVEngineKit/App/Bridge'
    script = work / 'main.swift'
    script.write_text(probe)
    subprocess.run(['xcrun','clang','-c',str(bridge/'TVEFormatHelpers.c'),'-o',str(work/'format.o')],check=True)
    subprocess.run(['xcrun','swiftc','-swift-version','6','-import-objc-header',str(bridge/'include/TVEFormatHelpers.h'),
                    str(script),str(work/'format.o'),'-o',str(work/'test')],check=True)
    subprocess.run([str(work/'test'), str(work)],check=True)
