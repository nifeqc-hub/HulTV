#!/bin/bash
set -euo pipefail
: "${M:?}"
for name in "$@";do
    dest="$M/$name"
    lib="$dest/lib/arm64-v8a"
    mkdir -p "$lib" "$dest/assets"
    cp "$M/bench/res.apk" "$dest/app.apk"
    cp "$M/bench/classes.dex" "$dest/"
    core="$M/out/lib/arm64-v8a/libiptv.so"
    if [[ -f "$M/next/libiptv.so" ]]; then core="$M/next/libiptv.so"; fi
    cp "$core" "$M/out/lib/arm64-v8a/libjnidispatch.so" "$lib/"
    cp Vendor/TVEngine/TVEngineAndroid/jniLibs/arm64-v8a/libtve_owned_core.so "$lib/"
    cp Android/speech/*.txt Speech/*-LICENSE.txt "$dest/assets/"
    if [[ $name == whisper ]];then
        bash scripts/yamnet.sh
        cp .build/speech/{tiny.bin,silero-vad.bin,yamnet.onnx} Speech/Models/{gtcrn.bin,yamnet-LICENSE.txt} "$dest/assets/"
        cp Speech/DeepFilter/{DeepFilterNet-LICENSE,DeepFilterNet-ThirdPartyNotices}.txt "$dest/assets/"
    elif [[ $name == zip ]];then
        cp "$dest"/{libonnxruntime,libspeech,libsherpa-onnx-c-api}.so "$lib/"
        mkdir -p "$dest/assets/a8/zip"
        for f in encoder decoder joiner;do
            cp "$M/assets/zip/$f-epoch-99-avg-1.int8.onnx" "$dest/assets/a8/zip/$f.onnx"
        done
        cp "$M/assets/zip/tokens.txt" "$dest/assets/a8/zip/"
    elif [[ $name == moon ]];then
        cp "$dest"/{libonnxruntime,libspeech,libmoonshine}.so "$lib/"
        for lang in en zh ja es;do
            d="$dest/assets/a8/$lang"
            mkdir -p "$d"
            cp "$M/assets/$lang"/{adapter.ort,cross_kv.ort,decoder_kv.ort,encoder.ort,frontend.model.ort,frontend.weights.ort,streaming_config.json,tokenizer.bin} "$d/"
        done
    else exit 2;fi
    (cd "$dest"; zip -q -0 -r app.apk assets lib classes.dex)
    zipalign -f -P 16 4 "$dest/app.apk" "$dest/aligned.apk"
    apksigner sign --ks "$M/out/debug.p12" --ks-pass pass:android --out "$M/$name.apk" "$dest/aligned.apk"
    apksigner verify "$M/$name.apk"
    aapt2 dump badging "$M/$name.apk" | grep -E 'package:|leanback-launchable-activity' | cut -c1-110
    shasum -a 256 "$M/$name.apk" >"$M/$name.sha"
done
