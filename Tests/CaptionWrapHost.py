"""Run the production wrapping loops on a Mac using AppKit and headless AWT fonts.
No UIKit/Android rendering claims. Supply a JDK via JAVA_HOME.
"""
import os
from pathlib import Path
import subprocess
import tempfile

root = Path(__file__).resolve().parents[1]
swift = (root / 'Apple/Playback/CaptionOverlayView.swift').read_text()
java = (root / 'Android/src/local/beck/iptv/playback/CaptionOverlayRenderer.java').read_text()
swift = swift[swift.index('struct CaptionLine:'):].split('\n}', 1)[0] + '\n}'
java = java[java.index('    private static int greedyBest('):java.rindex('}')]
jdk = Path(os.environ['JAVA_HOME']) / 'bin'

with tempfile.TemporaryDirectory() as tmp:
    folder = Path(tmp)
    script = folder / 'Probe.swift'
    script.write_text('import AppKit\ntypealias UIFont = NSFont\n' + swift + r'''
for size in [CGFloat(22), CGFloat(42), CGFloat(64)] {
    let font = NSFont.systemFont(ofSize: size)
    func width(_ s: String) -> CGFloat {
        ceil((s as NSString).size(withAttributes: [.font:font, .kern:CGFloat(0)]).width)
    }
    let row = CaptionLine(body:"甲。乙。丙丙丙。", utf16:[2,4,5,6], sentences_utf16:[2,4])
    precondition(row.wrap(width: width(row.body), font: font) == [row.body])
    precondition(row.wrap(width: max(width("甲。乙。"),width("丙丙丙。")), font: font) == ["甲。乙。","丙丙丙。"])
    let short = row.wrap(width: width("甲。"), font: font)!
    precondition(short.count == 3 && short[0] == "甲。" && short[2].hasSuffix("\u{2026}"))
    precondition(short.allSatisfy { width($0) <= width("甲。") })
    let other = CaptionLine(body:"甲。乙乙乙。", utf16:[2,3,4], sentences_utf16:[2])
    precondition(other.wrap(width: width("乙乙乙。"), font: font) == ["甲。","乙乙乙。"])
    let tight = CaptionLine(body:"甲。乙乙乙乙乙乙乙乙乙乙",utf16:Array(2...11),sentences_utf16:[2])
    let parts = tight.wrap(width: max(width("甲。乙乙"),width("乙乙乙乙")),font:font)
    precondition(parts?.count == 3 && parts?.joined() == tight.body)
    for token in ["W", "e\u{301}", "👩‍💻", "👍🏽", "🇬🇧"] {
        let four = String(repeating: token, count: 4)
        let unbroken = CaptionLine(body: String(repeating: four, count: 2), utf16: [], sentences_utf16: nil)
        let exact = unbroken.wrap(width: width(four), font: font)!
        precondition(exact.joined() == unbroken.body && exact.count <= 3)
        let over = CaptionLine(body: String(repeating: four, count: 8), utf16: [], sentences_utf16: nil)
        let clipped = over.wrap(width: width(four), font: font)!
        precondition(clipped.count == 3 && clipped.last!.hasSuffix("\u{2026}"))
        for line in clipped {
            let visible = line.hasSuffix("\u{2026}") ? String(line.dropLast()) : line
            precondition(!visible.isEmpty && visible.allSatisfy { String($0) == token })
            precondition(width(line) <= width(four))
        }
    }
    precondition(row.wrap(width: 0, font: font) == nil)
    precondition(row.wrap(width: 1, font: font) == nil)
    precondition(CaptionLine(body: "   ", utf16: [], sentences_utf16: nil).wrap(width: 120, font: font) == nil)
}
print("Swift wrap passed")
''')
    subprocess.run(['xcrun', 'swift', str(script)], check=True)
    source = folder / 'Probe.java'
    source.write_text(r'''
import java.awt.Font;
import java.awt.font.FontRenderContext;
class Probe {
    record JSONArray(int... values) {
        int length() { return values.length; }
        int optInt(int i) { return values[i]; }
        int optInt(int i,int fallback) { return values[i]; }
    }
    record JSONObject(String body, JSONArray cuts, JSONArray sentences) {
        String optString(String k) { return body; }
        JSONArray optJSONArray(String k) { return k.equals("utf16") ? cuts : sentences; }
    }
    record TextView(Font font) {
        TextView getPaint() { return this; }
        int measureText(String text) {
            return (int)Math.ceil(font.getStringBounds(text,new FontRenderContext(null,true,true)).getWidth());
        }
    }
''' + java + r'''
    public static void main(String[] args) {
        for (int size:new int[]{22,42,64}) {
            TextView view=new TextView(new Font("Dialog",Font.PLAIN,size));
            JSONObject row=new JSONObject("甲。乙。丙丙丙。",new JSONArray(2,4,5,6),new JSONArray(2,4));
            int width=Math.max(view.measureText("甲。乙。"),view.measureText("丙丙丙。"));
            assert row.body.equals(wrap(row,view,view.measureText(row.body)));
            assert "甲。乙。\n丙丙丙。".equals(wrap(row,view,width));
            String[] cut = wrap(row,view,view.measureText("甲。")).split("\n");
            assert cut.length == 3 && cut[0].equals("甲。") && cut[2].endsWith("\u2026");
            for (String part : cut) assert view.measureText(part) <= view.measureText("甲。");
            JSONObject other=new JSONObject("甲。乙乙乙。",new JSONArray(2,3,4),new JSONArray(2));
            assert "甲。\n乙乙乙。".equals(wrap(other,view,view.measureText("乙乙乙。")));
            JSONObject tight=new JSONObject("甲。乙乙乙乙乙乙乙乙乙乙",new JSONArray(2,3,4,5,6,7,8,9,10,11),new JSONArray(2));
            String parts=wrap(tight,view,Math.max(view.measureText("甲。乙乙"),view.measureText("乙乙乙乙")));
            assert parts.split("\n").length==3 && parts.replace("\n","").equals(tight.body);
            for (String token : new String[]{"W", "e\u0301", "👩‍💻", "👍🏽", "🇬🇧"}) {
                int available = view.measureText(token.repeat(4));
                JSONObject unbroken = new JSONObject(token.repeat(8), new JSONArray(), null);
                String exact = wrap(unbroken, view, available);
                assert exact.replace("\n", "").equals(unbroken.body) && exact.split("\n").length <= 3;
                JSONObject over = new JSONObject(token.repeat(32), new JSONArray(), null);
                String[] clipped = wrap(over, view, available).split("\n");
                assert clipped.length == 3 && clipped[2].endsWith("\u2026");
                for (String line : clipped) {
                    String visible = line.endsWith("\u2026") ? line.substring(0, line.length()-1) : line;
                    assert !visible.isEmpty() && visible.replace(token, "").isEmpty();
                    assert view.measureText(line) <= available;
                }
            }
            assert wrap(row,view,0) == null;
            assert wrap(row,view,1) == null;
            assert wrap(new JSONObject("   ", new JSONArray(), null),view,120) == null;
        }
        System.out.println("Java wrap passed");
    }
}
''')
    subprocess.run([jdk/'javac', '-encoding', 'UTF-8', source], check=True)
    subprocess.run([jdk/'java', '-Djava.awt.headless=true', '-ea', '-cp', folder, 'Probe'], check=True)
