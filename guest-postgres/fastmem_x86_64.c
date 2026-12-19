/* SPDX-License-Identifier: 0BSD */
/*
 * Clean-room x86_64 SSE2 + ERMS memcpy/memmove interposer for musl guests:
 *   0..=128 B   : branchless overlapping unaligned scalar/XMM loads and stores
 *   129..=2048 B: unaligned 16 B head + 64/16 B aligned XMM loop + 16 B tail
 *                 (forward when dst <= src or non-overlapping; backward on
 *                 src < dst < src + n overlap)
 *   > 2048 B    : forward ERMS/FSRM rep movsb when dst <= src or dst - src >= n;
 *                 backward 64/16 B aligned XMM loop when src < dst < src + n
 */

#if !defined(__x86_64__)
#error "fastmem_x86_64.c requires an x86_64 target"
#endif
#if defined(__AVX__)
#error "compile fastmem_x86_64.c with -mno-avx to avoid VEX-prefixed instructions"
#endif

#include <emmintrin.h>
#include <stddef.h>
#include <stdint.h>

typedef uint16_t __attribute__((__may_alias__, __aligned__(1))) fastmem_u16_ua;
typedef uint32_t __attribute__((__may_alias__, __aligned__(1))) fastmem_u32_ua;
typedef uint64_t __attribute__((__may_alias__, __aligned__(1))) fastmem_u64_ua;

#define FASTMEM_BARRIER() __asm__ volatile("" ::: "memory")

static __attribute__((__always_inline__)) inline void *
fastmem_small_0_128(void *dst, const void *src, size_t n)
{
	uint8_t *d = (uint8_t *)dst;
	const uint8_t *s = (const uint8_t *)src;

	if (n <= 16) {
		if (n >= 8) {
			uint64_t a = *(const fastmem_u64_ua *)s;
			uint64_t b = *(const fastmem_u64_ua *)(s + n - 8);
			FASTMEM_BARRIER();
			*(fastmem_u64_ua *)d = a;
			*(fastmem_u64_ua *)(d + n - 8) = b;
			return dst;
		}
		if (n >= 4) {
			uint32_t a = *(const fastmem_u32_ua *)s;
			uint32_t b = *(const fastmem_u32_ua *)(s + n - 4);
			FASTMEM_BARRIER();
			*(fastmem_u32_ua *)d = a;
			*(fastmem_u32_ua *)(d + n - 4) = b;
			return dst;
		}
		if (n >= 2) {
			uint16_t a = *(const fastmem_u16_ua *)s;
			uint16_t b = *(const fastmem_u16_ua *)(s + n - 2);
			FASTMEM_BARRIER();
			*(fastmem_u16_ua *)d = a;
			*(fastmem_u16_ua *)(d + n - 2) = b;
			return dst;
		}
		if (n == 1)
			*d = *s;
		return dst;
	}

	if (n <= 32) {
		__m128i a = _mm_loadu_si128((const __m128i *)s);
		__m128i b = _mm_loadu_si128((const __m128i *)(s + n - 16));
		FASTMEM_BARRIER();
		_mm_storeu_si128((__m128i *)d, a);
		_mm_storeu_si128((__m128i *)(d + n - 16), b);
		return dst;
	}

	if (n <= 64) {
		__m128i a0 = _mm_loadu_si128((const __m128i *)s);
		__m128i a1 = _mm_loadu_si128((const __m128i *)(s + 16));
		__m128i b0 = _mm_loadu_si128((const __m128i *)(s + n - 32));
		__m128i b1 = _mm_loadu_si128((const __m128i *)(s + n - 16));
		FASTMEM_BARRIER();
		_mm_storeu_si128((__m128i *)d, a0);
		_mm_storeu_si128((__m128i *)(d + 16), a1);
		_mm_storeu_si128((__m128i *)(d + n - 32), b0);
		_mm_storeu_si128((__m128i *)(d + n - 16), b1);
		return dst;
	}

	{
		__m128i a0 = _mm_loadu_si128((const __m128i *)s);
		__m128i a1 = _mm_loadu_si128((const __m128i *)(s + 16));
		__m128i a2 = _mm_loadu_si128((const __m128i *)(s + 32));
		__m128i a3 = _mm_loadu_si128((const __m128i *)(s + 48));
		__m128i b0 = _mm_loadu_si128((const __m128i *)(s + n - 64));
		__m128i b1 = _mm_loadu_si128((const __m128i *)(s + n - 48));
		__m128i b2 = _mm_loadu_si128((const __m128i *)(s + n - 32));
		__m128i b3 = _mm_loadu_si128((const __m128i *)(s + n - 16));
		FASTMEM_BARRIER();
		_mm_storeu_si128((__m128i *)d, a0);
		_mm_storeu_si128((__m128i *)(d + 16), a1);
		_mm_storeu_si128((__m128i *)(d + 32), a2);
		_mm_storeu_si128((__m128i *)(d + 48), a3);
		_mm_storeu_si128((__m128i *)(d + n - 64), b0);
		_mm_storeu_si128((__m128i *)(d + n - 48), b1);
		_mm_storeu_si128((__m128i *)(d + n - 32), b2);
		_mm_storeu_si128((__m128i *)(d + n - 16), b3);
		return dst;
	}
}

static __attribute__((__always_inline__)) inline void *
fastmem_copy(void *dst, const void *src, size_t n)
{
	if (__builtin_expect(n <= 128, 1))
		return fastmem_small_0_128(dst, src, n);

	uint8_t *d = (uint8_t *)dst;
	const uint8_t *s = (const uint8_t *)src;
	uintptr_t u_dst = (uintptr_t)d;
	uintptr_t u_src = (uintptr_t)s;

	if (__builtin_expect(u_dst == u_src, 0))
		return dst;

	/* Forward safe when dst < src or when dst >= src + n (no backward overlap). */
	if (__builtin_expect(u_dst < u_src || (u_dst - u_src) >= n, 1)) {
		if (n <= 2048) {
			/*
			 * Pre-load unaligned 16 B head and tail before writing so even
			 * narrow forward overlaps (dst = src - k, 1 <= k < 16) never
			 * overwrite unread source bytes.
			 */
			__m128i h0 = _mm_loadu_si128((const __m128i *)s);
			__m128i t0 = _mm_loadu_si128((const __m128i *)(s + n - 16));
			FASTMEM_BARRIER();

			uintptr_t d_aligned = (u_dst + 16u) & ~(uintptr_t)15u;
			size_t off = (size_t)(d_aligned - u_dst);

			while (off <= n - 64) {
				__m128i v0 = _mm_loadu_si128((const __m128i *)(s + off));
				__m128i v1 = _mm_loadu_si128((const __m128i *)(s + off + 16));
				__m128i v2 = _mm_loadu_si128((const __m128i *)(s + off + 32));
				__m128i v3 = _mm_loadu_si128((const __m128i *)(s + off + 48));
				FASTMEM_BARRIER();
				_mm_store_si128((__m128i *)(d + off), v0);
				_mm_store_si128((__m128i *)(d + off + 16), v1);
				_mm_store_si128((__m128i *)(d + off + 32), v2);
				_mm_store_si128((__m128i *)(d + off + 48), v3);
				off += 64;
			}

			while (off < n - 16) {
				__m128i v0 = _mm_loadu_si128((const __m128i *)(s + off));
				FASTMEM_BARRIER();
				_mm_store_si128((__m128i *)(d + off), v0);
				off += 16;
			}

			_mm_storeu_si128((__m128i *)d, h0);
			_mm_storeu_si128((__m128i *)(d + n - 16), t0);
			return dst;
		}

		uint8_t *di = d;
		const uint8_t *si = s;
		size_t cx = n;
		__asm__ volatile("rep movsb"
		                 : "+D"(di), "+S"(si), "+c"(cx)
		                 :
		                 : "memory");
		return dst;
	}

	/*
	 * Backward overlap (src < dst < src + n, n > 128): pre-load unaligned
	 * 16 B tail and head, step downward with 16-byte-aligned XMM stores,
	 * then commit the pre-loaded tail and head.
	 */
	{
		__m128i t0 = _mm_loadu_si128((const __m128i *)(s + n - 16));
		__m128i h0 = _mm_loadu_si128((const __m128i *)s);
		FASTMEM_BARRIER();

		uintptr_t end_d = u_dst + n;
		uintptr_t d_end_aligned = (end_d - 1u) & ~(uintptr_t)15u;
		size_t tail_bytes = (size_t)(end_d - d_end_aligned);
		size_t off = n - tail_bytes;

		while (off >= 80) {
			off -= 64;
			__m128i v0 = _mm_loadu_si128((const __m128i *)(s + off));
			__m128i v1 = _mm_loadu_si128((const __m128i *)(s + off + 16));
			__m128i v2 = _mm_loadu_si128((const __m128i *)(s + off + 32));
			__m128i v3 = _mm_loadu_si128((const __m128i *)(s + off + 48));
			FASTMEM_BARRIER();
			_mm_store_si128((__m128i *)(d + off), v0);
			_mm_store_si128((__m128i *)(d + off + 16), v1);
			_mm_store_si128((__m128i *)(d + off + 32), v2);
			_mm_store_si128((__m128i *)(d + off + 48), v3);
		}

		while (off > 16) {
			off -= 16;
			__m128i v0 = _mm_loadu_si128((const __m128i *)(s + off));
			FASTMEM_BARRIER();
			_mm_store_si128((__m128i *)(d + off), v0);
		}

		_mm_storeu_si128((__m128i *)(d + n - 16), t0);
		_mm_storeu_si128((__m128i *)d, h0);
		return dst;
	}
}

__attribute__((__visibility__("default"))) void *
memcpy(void *restrict dst, const void *restrict src, size_t n)
{
	return fastmem_copy(dst, src, n);
}

__attribute__((__visibility__("default"))) void *
memmove(void *dst, const void *src, size_t n)
{
	return fastmem_copy(dst, src, n);
}

__attribute__((__visibility__("default"))) void *
__memcpy_chk(void *restrict dst, const void *restrict src, size_t len, size_t destlen)
{
	if (__builtin_expect(destlen < len, 0))
		__builtin_trap();
	return fastmem_copy(dst, src, len);
}

__attribute__((__visibility__("default"))) void *
__memmove_chk(void *dst, const void *src, size_t len, size_t destlen)
{
	if (__builtin_expect(destlen < len, 0))
		__builtin_trap();
	return fastmem_copy(dst, src, len);
}
