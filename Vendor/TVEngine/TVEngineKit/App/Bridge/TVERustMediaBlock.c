#include "include/TVERustMediaBlock.h"
#include <stdatomic.h>
#include <stdlib.h>
#include <malloc/malloc.h>
#include <stdbool.h>
#include <stddef.h>

/* Stable native payload only. No second reservation, scope object or accepted map. */
typedef struct {
    uint32_t abi_major, struct_size;
    uint64_t scope_handle;
    TVERustScopeKey key;
    uint64_t token, primary_lease;
    const void *view_data;
    uint64_t view_length;
    uint32_t charged_bytes;
    _Atomic(uint32_t) references, allocation_claim, return_claim;
    void (*completion)(void *, int32_t);
    void *completion_refcon;
} TVERustMediaBlockContext;
_Static_assert(sizeof(TVERustMediaBlockContext) == 144, "media context size");
_Static_assert(_Alignof(TVERustMediaBlockContext) == 8, "media context alignment");
_Static_assert(offsetof(TVERustMediaBlockContext, key) == 16, "media key offset");
_Static_assert(offsetof(TVERustMediaBlockContext, charged_bytes) == 112, "media charge offset");
_Static_assert(offsetof(TVERustMediaBlockContext, completion) == 128, "media completion offset");
_Static_assert(offsetof(TVERustMediaBlockContext, references) == 116, "media references offset");
_Static_assert(offsetof(TVERustMediaBlockContext, allocation_claim) == 120, "media allocation offset");
_Static_assert(offsetof(TVERustMediaBlockContext, return_claim) == 124, "media return offset");
_Static_assert(offsetof(TVERustMediaBlockContext, completion_refcon) == 136, "media completion context offset");

static int32_t return_primary(TVERustMediaBlockContext *context, uint32_t kind, bool valid) {
    uint32_t expected = 0;
    if (!atomic_compare_exchange_strong(&context->return_claim, &expected, 1)) return 16;
    int32_t status = tve_rust_host_lease_return(1, context->primary_lease, kind);
    if (!valid && status == 0) status = 17;
    atomic_store_explicit(&context->return_claim,
        status == 0 ? 2 : (UINT32_C(0x80000000) | (uint32_t)status), memory_order_release);
    return status;
}
static void release_context(TVERustMediaBlockContext *context) {
    if (atomic_fetch_sub_explicit(&context->references, 1, memory_order_acq_rel) != 1) return;
    TVERustScopeKey key = context->key;
    uint64_t scope = context->scope_handle, token = context->token, lease = context->primary_lease;
    uint32_t charge = context->charged_bytes;
    uint32_t result = atomic_load_explicit(&context->return_claim, memory_order_acquire);
    int32_t status = result == 2 ? 0 : (int32_t)(result & UINT32_C(0x7fffffff));
    if (result == 0 || result == 1) status = 16;
    void (*completion)(void *, int32_t) = context->completion;
    void *refcon = context->completion_refcon;
    free(context);
    int32_t finished = tve_rust_media_block_finish(1, scope, &key, 64, token, lease, charge, status);
    completion(refcon, finished == 0 ? status : finished);
}
static void *allocate_block(void *refcon, size_t size) {
    TVERustMediaBlockContext *context = refcon;
    if (size != context->view_length) return NULL;
    uint32_t expected = 0;
    if (!atomic_compare_exchange_strong(&context->allocation_claim, &expected, 1)) return NULL;
    atomic_fetch_add_explicit(&context->references, 1, memory_order_relaxed);
    return (void *)context->view_data;
}
static void free_block(void *refcon, void *memory, size_t size) {
    TVERustMediaBlockContext *context = refcon;
    (void)return_primary(context, 1, memory == context->view_data && size == context->view_length);
    release_context(context);
}
int32_t TVERustMediaCreateBlock(uint32_t major, uint64_t scope,
    const TVERustScopeKey *key, uint32_t key_size, uint64_t token, uint64_t lease,
    uint64_t now_ns, CFAllocatorRef structure_allocator, void (*completion)(void *, int32_t),
    void *refcon, CMBlockBufferRef *out, uint32_t *ownership) {
    if (!out || (uintptr_t)out % _Alignof(CMBlockBufferRef) || !ownership ||
        (uintptr_t)ownership % _Alignof(uint32_t)) return 3;
    *out = NULL; *ownership = 0;
    if (major != 1) return 1;
    if (!key || key_size != 64 || (uintptr_t)key % _Alignof(TVERustScopeKey) || !completion || !refcon) return 3;
    TVERustView view = { .abi_major = 1, .struct_size = 32 };
    int32_t status = tve_rust_lease_view(1, lease, &view);
    if (status != 0) return status;
    if (!view.data || view.length == 0 || view.length > SIZE_MAX) return 6;
    size_t charge = malloc_good_size(sizeof(TVERustMediaBlockContext));
    if (charge < 144 || charge > 256) return 7;
    status = tve_rust_media_block_admit(1, scope, key, 64, token, lease, (uint32_t)charge, now_ns);
    if (status != 0) return status;
    *ownership = 1;
    TVERustMediaBlockContext *context = malloc(charge);
    if (!context || malloc_size(context) > charge) {
        free(context);
        int32_t returned = tve_rust_host_lease_return(1, lease, 2);
        int32_t finished = tve_rust_media_block_finish(1, scope, key, 64, token, lease, (uint32_t)charge, returned);
        completion(refcon, finished == 0 ? 18 : finished);
        return 18;
    }
    *context = (TVERustMediaBlockContext){ .abi_major = 1, .struct_size = 144,
        .scope_handle = scope, .key = *key, .token = token, .primary_lease = lease,
        .view_data = view.data, .view_length = view.length, .charged_bytes = (uint32_t)charge,
        .completion = completion, .completion_refcon = refcon };
    atomic_init(&context->references, 1);
    atomic_init(&context->allocation_claim, 0);
    atomic_init(&context->return_claim, 0);
    CMBlockBufferCustomBlockSource source;
    source.version = kCMBlockBufferCustomBlockSourceVersion;
    source.AllocateBlock = allocate_block; source.FreeBlock = free_block; source.refCon = context;
    CMBlockBufferRef block = NULL;
    OSStatus created = CMBlockBufferCreateWithMemoryBlock(structure_allocator, NULL,
        (size_t)view.length, NULL, &source, 0, (size_t)view.length,
        kCMBlockBufferAssureMemoryNowFlag, &block);
    if (created != 0 || block == NULL || atomic_load(&context->allocation_claim) == 0) {
        if (block) CFRelease(block);
        if (atomic_load(&context->allocation_claim) == 0) (void)return_primary(context, 2, true);
        release_context(context);
        return created != 0 ? created : 17;
    }
    *out = block;
    release_context(context);
    return 0;
}
