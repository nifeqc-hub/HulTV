#ifndef TVE_RUST_MEDIA_BLOCK_H
#define TVE_RUST_MEDIA_BLOCK_H
#include <CoreMedia/CoreMedia.h>
#include "TVERustBuffer.h"
#ifdef __cplusplus
extern "C" {
#endif
/* On ownership==0 the caller still owns primary/token and completion_refcon.
 * On ownership==1 this helper owns their final return, including every failure.
 * completion consumes the caller's retained refcon after the context is freed. */
int32_t TVERustMediaCreateBlock(uint32_t abi_major, uint64_t scope_handle,
    const TVERustScopeKey *key, uint32_t key_size, uint64_t token,
    uint64_t primary_lease, uint64_t now_ns, CFAllocatorRef structure_allocator,
    void (*completion)(void *, int32_t), void *completion_refcon,
    CMBlockBufferRef *block_out, uint32_t *context_took_ownership);
#ifdef __cplusplus
}
#endif
#endif
