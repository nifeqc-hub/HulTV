"""Pack the pinned DNS3 streaming GTCRN into the native float32 layout.

Offline developer tool only. Requires numpy and onnx. The distributed asset
is generated once, with no Python or external graph parser on either TV.
"""
import argparse
import hashlib
from pathlib import Path
import numpy as np
import onnx

SOURCE = ("https://raw.githubusercontent.com/Xiaobin-Rong/gtcrn/"
          "3862c44808dca492ea5a8a145d2dc2a1028d08c8/stream/onnx_models/gtcrn_simple.onnx")
SHA = "b4718df6228e7bdf1a8a435cf98f838636eb2fd331acabf86ba87c5192ebcb87"


def pack(model):
    data = Path(model).read_bytes()
    if hashlib.sha256(data).hexdigest() != SHA:
        raise ValueError("Expected the pinned GTCRN graph from " + SOURCE)
    graph = onnx.load_model_from_string(data).graph
    tensors = {t.name: onnx.numpy_helper.to_array(t) for t in graph.initializer}
    result = bytearray(b"GTCRN01\0")

    def emit(*values):
        for value in values:
            result.extend(np.asarray(value, dtype="<f4").tobytes(order="C"))

    def weights(index):
        return [tensors[k] for k in graph.node[index].input if k in tensors]

    def conv(index, bn=None, activation=None, groups=1):
        # Keep the output channel contiguous for vectorized dot products.
        kernel, bias = weights(index)
        depth = kernel.shape[-2] == 3
        if bn is not None:
            gamma, beta, mean, var = weights(bn)
            scale = gamma / np.sqrt(var + 1e-5)
            bias = (bias - mean) * scale + beta
            if depth:
                kernel = kernel[:, :, ::-1, ::-1]
            else:
                kernel = kernel.reshape(groups, kernel.shape[0] // groups, -1, 1, kernel.shape[-1])
                kernel = kernel.swapaxes(1, 2).reshape(len(bias), -1, 1, kernel.shape[-1])
            kernel = kernel * scale[:, None, None, None]
        if depth:
            emit(kernel[:, 0].transpose(1, 2, 0))
        else:
            emit(kernel.reshape(groups, len(bias) // groups, kernel.shape[1], -1).transpose(0, 3, 2, 1))
        emit(bias)
        if activation is not None:
            emit(*weights(activation))

    def gru(index):
        w, r, b = weights(index)[:3]
        for wi, ri, bi in zip(w, r, b):
            emit(wi.T, ri.T, bi)

    def temporal(index, decoder):
        if decoder:
            conv(index, index + 1, index + 2)
            conv(index + 4, index + 6, index + 7)
            conv(index + 8, index + 9)
            attention = index + 13
        else:
            conv(index, activation=index + 1)
            conv(index + 4, activation=index + 5)
            conv(index + 6)
            attention = index + 10
        gru(attention)
        emit(*weights(attention + 3), *weights(attention + 4))

    def recurrent(index, second, fc, norm):
        gru(index)
        gru(second)
        emit(*weights(fc), *weights(fc + 1), *weights(norm), *weights(norm + 1))

    emit(*weights(15))
    conv(24, activation=25)
    conv(26, activation=27, groups=2)
    for block in (37, 73, 109):
        temporal(block, False)
    for base in (0, 60):
        recurrent(146 + base, 151 + base, 156 + base, 166 + base)
        recurrent(176 + base, 180 + base, 185 + base, 196 + base)
    for block in (274, 314, 354):
        temporal(block, True)
    conv(385, 386, 387, groups=2)
    conv(389, 390)
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("model", help=SOURCE)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    output = pack(args.model)
    print(len(output), hashlib.sha256(output).hexdigest())
    args.output.write_bytes(output)
