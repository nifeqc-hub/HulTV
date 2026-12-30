# The speech JNI and OCR Java bindings must resolve the exact same runtime.
# Source from the repository root.
onnx_version=1.20.0
onnx_aar="$PWD/.build/android/onnxruntime-android-$onnx_version.aar"
onnx_sha=07a8f71ef890afed8c6087a56220e6d558a492804276ee2dd7cb7f6262242027
onnx_url="https://repo.maven.apache.org/maven2/com/microsoft/onnxruntime/onnxruntime-android/$onnx_version/onnxruntime-android-$onnx_version.aar"
