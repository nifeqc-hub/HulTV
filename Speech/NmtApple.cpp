// Lightweight INT8 NMT engine for tvOS (CTranslate2 + SentencePiece + zlib zip extractor).
#include "NmtApple.h"
#include "NmtSession.hpp"
#include <zlib.h>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <memory>
#include <string>
#include <vector>

struct TVNmt : NmtSession { using NmtSession::NmtSession; };

TVNmt *tv_nmt_create(const char *model_dir, const char *source_sp, const char *target_sp, int family) {
    if (!model_dir || !source_sp || family < 0 || family > 2) return nullptr;
    try {
        return new TVNmt(model_dir, source_sp, target_sp, static_cast<NmtFamily>(family));
    } catch (...) {
        return nullptr;
    }
}

char *tv_nmt_translate(TVNmt *nmt, const char *text, const char *source, const char *target) {
    if (!nmt || !text || !source || !target) return nullptr;
    try {
        const auto output = nmt->translate(text, source, target);
        if (output.empty()) return nullptr;
        char *copy = static_cast<char *>(std::malloc(output.size() + 1));
        if (copy) std::memcpy(copy, output.c_str(), output.size() + 1);
        return copy;
    } catch (...) {
        return nullptr;
    }
}

void tv_nmt_free(char *text) { std::free(text); }
void tv_nmt_destroy(TVNmt *nmt) { delete nmt; }

namespace {
uint16_t rd16(const uint8_t *p) { return uint16_t(p[0]) | (uint16_t(p[1]) << 8); }
uint32_t rd32(const uint8_t *p) {
    return uint32_t(p[0]) | (uint32_t(p[1]) << 8) | (uint32_t(p[2]) << 16) | (uint32_t(p[3]) << 24);
}
bool inflate_raw(const uint8_t *src, size_t srcLen, std::vector<uint8_t> &dst, size_t expected) {
    dst.resize(expected);
    z_stream zs{};
    zs.next_in = const_cast<Bytef *>(reinterpret_cast<const Bytef *>(src));
    zs.avail_in = static_cast<uInt>(srcLen);
    zs.next_out = reinterpret_cast<Bytef *>(dst.data());
    zs.avail_out = static_cast<uInt>(expected);
    if (inflateInit2(&zs, -MAX_WBITS) != Z_OK) return false;
    const int rc = inflate(&zs, Z_FINISH);
    const size_t total = zs.total_out;
    inflateEnd(&zs);
    return (rc == Z_STREAM_END || rc == Z_OK) && total == expected;
}
} // namespace

int tv_nmt_extract_argos(const char *zip_path, const char *out_dir) {
    if (!zip_path || !out_dir) return 0;
    try {
        namespace fs = std::filesystem;
        std::ifstream in(zip_path, std::ios::binary | std::ios::ate);
        if (!in) return 0;
        const auto fileSize = static_cast<size_t>(in.tellg());
        if (fileSize < 22 || fileSize > 400ULL * 1024 * 1024) return 0;
        in.seekg(0);
        std::vector<uint8_t> buf(fileSize);
        if (!in.read(reinterpret_cast<char *>(buf.data()), static_cast<std::streamsize>(fileSize))) return 0;

        // Locate End of Central Directory record.
        size_t eocd = std::string::npos;
        const size_t minPos = fileSize > 65557 ? fileSize - 65557 : 0;
        for (size_t i = fileSize - 22; ; --i) {
            if (rd32(buf.data() + i) == 0x06054b50) { eocd = i; break; }
            if (i == minPos) break;
        }
        if (eocd == std::string::npos) return 0;
        const uint16_t entries = rd16(buf.data() + eocd + 10);
        const uint32_t cdSize = rd32(buf.data() + eocd + 12);
        const uint32_t cdOffset = rd32(buf.data() + eocd + 16);
        if (static_cast<size_t>(cdOffset) + cdSize > fileSize) return 0;

        fs::path root(out_dir);
        fs::create_directories(root);
        size_t pos = cdOffset;
        size_t totalExtracted = 0;
        for (uint16_t e = 0; e < entries; ++e) {
            if (pos + 46 > fileSize || rd32(buf.data() + pos) != 0x02014b50) return 0;
            const uint16_t method = rd16(buf.data() + pos + 10);
            const uint32_t compSize = rd32(buf.data() + pos + 20);
            const uint32_t uncompSize = rd32(buf.data() + pos + 24);
            const uint16_t nameLen = rd16(buf.data() + pos + 28);
            const uint16_t extraLen = rd16(buf.data() + pos + 30);
            const uint16_t commentLen = rd16(buf.data() + pos + 32);
            const uint32_t localOffset = rd32(buf.data() + pos + 42);
            if (pos + 46 + nameLen + extraLen + commentLen > fileSize) return 0;
            std::string name(reinterpret_cast<const char *>(buf.data() + pos + 46), nameLen);
            pos += 46 + nameLen + extraLen + commentLen;

            const auto slash = name.find('/');
            if (slash == std::string::npos || slash + 1 >= name.size() || name.back() == '/') continue;
            std::string rel = name.substr(slash + 1);
            if (!(rel == "sentencepiece.model" || rel.rfind("model/", 0) == 0)) continue;
            if (rel.find("..") != std::string::npos || rel.front() == '/') return 0;

            if (static_cast<size_t>(localOffset) + 30 > fileSize || rd32(buf.data() + localOffset) != 0x04034b50) return 0;
            const uint16_t lName = rd16(buf.data() + localOffset + 26);
            const uint16_t lExtra = rd16(buf.data() + localOffset + 28);
            const size_t dataOff = static_cast<size_t>(localOffset) + 30 + lName + lExtra;
            if (dataOff + compSize > fileSize) return 0;
            totalExtracted += uncompSize;
            if (totalExtracted > 450ULL * 1024 * 1024) return 0;

            std::vector<uint8_t> plain;
            const uint8_t *payload = nullptr;
            if (method == 0 && compSize == uncompSize) {
                payload = buf.data() + dataOff;
            } else if (method == 8) {
                if (!inflate_raw(buf.data() + dataOff, compSize, plain, uncompSize)) return 0;
                payload = plain.data();
            } else {
                return 0;
            }
            fs::path target = root / rel;
            fs::create_directories(target.parent_path());
            std::ofstream out(target, std::ios::binary);
            if (!out.write(reinterpret_cast<const char *>(payload), static_cast<std::streamsize>(uncompSize))) return 0;
        }
        return fs::is_regular_file(root / "model/model.bin") && fs::is_regular_file(root / "sentencepiece.model") ? 1 : 0;
    } catch (...) {
        return 0;
    }
}
