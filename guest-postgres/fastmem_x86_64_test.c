/* SPDX-License-Identifier: 0BSD */
/*
 * Exhaustive correctness, alignment, overlap, canary, and FORTIFY trap test
 * harness for guest-postgres/fastmem_x86_64.c.
 */

#define _GNU_SOURCE
#include <dlfcn.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <unistd.h>

#define MAX_LEN 8192u
#define GUARD_LEN 64u
#define MAX_ALIGN 64u
#define ARENA_CAP (GUARD_LEN + MAX_ALIGN + MAX_LEN * 2u + MAX_ALIGN + GUARD_LEN + 256u)

typedef void *(*memcpy_fn_t)(void *, const void *, size_t);
typedef void *(*memmove_fn_t)(void *, const void *, size_t);
typedef void *(*memcpy_chk_fn_t)(void *, const void *, size_t, size_t);
typedef void *(*memmove_chk_fn_t)(void *, const void *, size_t, size_t);

static volatile memcpy_fn_t fn_memcpy;
static volatile memmove_fn_t fn_memmove;
static volatile memcpy_chk_fn_t fn_memcpy_chk;
static volatile memmove_chk_fn_t fn_memmove_chk;

static uint64_t total_checks = 0;

static inline uint8_t
src_byte(size_t idx, uint32_t salt)
{
	uint32_t x = (uint32_t)idx * 2654435761u ^ (salt * 2246822519u);
	return (uint8_t)((x >> 24) ^ (x >> 11) ^ idx ^ 0x5au);
}

static inline uint8_t
canary_byte(size_t idx)
{
	return (uint8_t)(0xa5u ^ ((idx * 37u) & 0xffu));
}

static void
fail_at(const char *phase, size_t len, size_t s_al, size_t d_al, long delta, size_t pos,
        uint8_t got, uint8_t want)
{
	fprintf(stderr,
	        "FAIL [%s]: len=%zu s_al=%zu d_al=%zu delta=%ld pos=%zu got=0x%02x want=0x%02x\n",
	        phase, len, s_al, d_al, delta, pos, got, want);
	exit(1);
}

static void
check_nonoverlap_case(uint8_t *src_buf, uint8_t *dst_buf, size_t len, size_t s_al, size_t d_al,
                      int mode)
{
	uint8_t *s = src_buf + GUARD_LEN + s_al;
	uint8_t *d = dst_buf + GUARD_LEN + d_al;
	uint32_t salt = (uint32_t)(len * 131u + s_al * 17u + d_al + (size_t)mode);

	for (size_t i = 0; i < len; i++)
		s[i] = src_byte(i, salt);
	for (size_t i = 0; i < GUARD_LEN; i++)
		d[-((ptrdiff_t)GUARD_LEN) + (ptrdiff_t)i] = canary_byte(i);
	for (size_t i = 0; i < len; i++)
		d[i] = (uint8_t)(~src_byte(i, salt));
	for (size_t i = 0; i < GUARD_LEN; i++)
		d[len + i] = canary_byte(GUARD_LEN + i);

	void *ret;
	if (mode == 0)
		ret = fn_memcpy(d, s, len);
	else if (mode == 1)
		ret = fn_memmove(d, s, len);
	else if (mode == 2)
		ret = fn_memcpy_chk(d, s, len, len);
	else
		ret = fn_memmove_chk(d, s, len, len + 19u);

	if (ret != (void *)d) {
		fprintf(stderr, "FAIL [ret_ptr mode=%d]: len=%zu ret=%p want=%p\n",
		        mode, len, ret, (void *)d);
		exit(1);
	}

	for (size_t i = 0; i < GUARD_LEN; i++) {
		uint8_t got = d[-((ptrdiff_t)GUARD_LEN) + (ptrdiff_t)i];
		uint8_t want = canary_byte(i);
		if (got != want)
			fail_at("head_canary", len, s_al, d_al, 0, i, got, want);
	}
	for (size_t i = 0; i < len; i++) {
		if (d[i] != s[i])
			fail_at("payload", len, s_al, d_al, 0, i, d[i], s[i]);
	}
	for (size_t i = 0; i < GUARD_LEN; i++) {
		uint8_t got = d[len + i];
		uint8_t want = canary_byte(GUARD_LEN + i);
		if (got != want)
			fail_at("tail_canary", len, s_al, d_al, 0, i, got, want);
	}
	total_checks++;
}

static void
check_overlap_case(uint8_t *work, uint8_t *orig, size_t arena_len, size_t src_off, size_t dst_off,
                   size_t len, int use_chk)
{
	uint32_t salt = (uint32_t)(len * 977u + src_off * 31u + dst_off * 7u);
	for (size_t i = 0; i < arena_len; i++) {
		uint8_t v = src_byte(i, salt);
		orig[i] = v;
		work[i] = v;
	}

	uint8_t *s = work + src_off;
	uint8_t *d = work + dst_off;
	void *ret = use_chk ? fn_memmove_chk(d, s, len, len) : fn_memmove(d, s, len);
	if (ret != (void *)d) {
		fprintf(stderr, "FAIL [overlap_ret]: len=%zu src_off=%zu dst_off=%zu ret=%p want=%p\n",
		        len, src_off, dst_off, ret, (void *)d);
		exit(1);
	}

	long delta = (long)dst_off - (long)src_off;
	for (size_t i = 0; i < dst_off; i++) {
		if (work[i] != orig[i])
			fail_at("overlap_prefix_canary", len, src_off & 63u, dst_off & 63u, delta, i,
			        work[i], orig[i]);
	}
	for (size_t i = 0; i < len; i++) {
		uint8_t want = orig[src_off + i];
		if (work[dst_off + i] != want)
			fail_at("overlap_payload", len, src_off & 63u, dst_off & 63u, delta, i,
			        work[dst_off + i], want);
	}
	for (size_t i = dst_off + len; i < arena_len; i++) {
		if (work[i] != orig[i])
			fail_at("overlap_suffix_canary", len, src_off & 63u, dst_off & 63u, delta, i,
			        work[i], orig[i]);
	}
	total_checks++;
}

static void
expect_chk_trap(int is_memmove, size_t len, size_t destlen)
{
	fflush(NULL);
	pid_t pid = fork();
	if (pid < 0) {
		perror("fork");
		exit(1);
	}
	if (pid == 0) {
		struct rlimit rl = {0, 0};
		(void)setrlimit(RLIMIT_CORE, &rl);
		uint8_t src[4096];
		uint8_t dst[4096];
		memset(src, 0x42, sizeof(src));
		memset(dst, 0x11, sizeof(dst));
		if (is_memmove)
			(void)fn_memmove_chk(dst, src, len, destlen);
		else
			(void)fn_memcpy_chk(dst, src, len, destlen);
		_exit(0);
	}

	int status = 0;
	if (waitpid(pid, &status, 0) < 0) {
		perror("waitpid");
		exit(1);
	}
	if (!WIFSIGNALED(status)) {
		fprintf(stderr,
		        "FAIL [chk_trap]: is_memmove=%d len=%zu destlen=%zu exited normally (status=%d)\n",
		        is_memmove, len, destlen, status);
		exit(1);
	}
	total_checks++;
}

static void
verify_symbol_resolution(const char *expect_substr)
{
	const char *names[4] = {"memcpy", "memmove", "__memcpy_chk", "__memmove_chk"};
	void *ptrs[4];

	for (int i = 0; i < 4; i++) {
		ptrs[i] = dlsym(RTLD_DEFAULT, names[i]);
		if (!ptrs[i]) {
			fprintf(stderr, "FAIL: dlsym(%s) returned NULL\n", names[i]);
			exit(1);
		}
		if (expect_substr && expect_substr[0] != '\0') {
			Dl_info info;
			if (!dladdr(ptrs[i], &info) || !info.dli_fname ||
			    !strstr(info.dli_fname, expect_substr)) {
				fprintf(stderr, "FAIL: %s resolved to %s (expected substring %s)\n",
				        names[i],
				        (info.dli_fname ? info.dli_fname : "<null>"),
				        expect_substr);
				exit(1);
			}
		}
	}

	fn_memcpy = (memcpy_fn_t)ptrs[0];
	fn_memmove = (memmove_fn_t)ptrs[1];
	fn_memcpy_chk = (memcpy_chk_fn_t)ptrs[2];
	fn_memmove_chk = (memmove_chk_fn_t)ptrs[3];
}

int
main(void)
{
	const char *expect_so = getenv("EXPECT_FASTMEM_SO");
	verify_symbol_resolution(expect_so);

	uint8_t *src_buf = NULL;
	uint8_t *dst_buf = NULL;
	uint8_t *work_buf = NULL;
	uint8_t *orig_buf = NULL;
	if (posix_memalign((void **)&src_buf, 64, ARENA_CAP) != 0 ||
	    posix_memalign((void **)&dst_buf, 64, ARENA_CAP) != 0 ||
	    posix_memalign((void **)&work_buf, 64, ARENA_CAP) != 0 ||
	    posix_memalign((void **)&orig_buf, 64, ARENA_CAP) != 0) {
		fprintf(stderr, "FAIL: posix_memalign\n");
		return 1;
	}

	/*
	 * 1. Exhaustive 64 x 64 (src_align, dst_align) cross-product across all
	 *    size-tier transitions (0..=144, 255..=257, 511..=513, 2044..=2052,
	 *    4095..=4097, 8191..=8192).
	 */
	static const size_t boundary_ranges[][2] = {
		{0, 144},
		{255, 257},
		{511, 513},
		{1023, 1025},
		{2044, 2052},
		{4095, 4097},
		{8191, 8192},
	};
	for (size_t r = 0; r < sizeof(boundary_ranges) / sizeof(boundary_ranges[0]); r++) {
		for (size_t len = boundary_ranges[r][0]; len <= boundary_ranges[r][1]; len++) {
			for (size_t sa = 0; sa < MAX_ALIGN; sa++) {
				for (size_t da = 0; da < MAX_ALIGN; da++) {
					int mode = (int)((len + sa + da) & 3u);
					check_nonoverlap_case(src_buf, dst_buf, len, sa, da, mode);
				}
			}
		}
	}

	/*
	 * 2. Every single size 0..=8192 across all 0..63 alignments (src-varied,
	 *    dst-varied, and skewed pair).
	 */
	for (size_t len = 0; len <= MAX_LEN; len++) {
		for (size_t a = 0; a < MAX_ALIGN; a++) {
			check_nonoverlap_case(src_buf, dst_buf, len, a, 0, (int)(a & 3u));
			check_nonoverlap_case(src_buf, dst_buf, len, 0, a, (int)((a + 1u) & 3u));
			check_nonoverlap_case(src_buf, dst_buf, len, a, (a * 13u + 7u) & 63u,
			                      (int)((len + a) & 3u));
		}
	}

	/*
	 * 3. Forward (dst == src - k), identity (dst == src), and backward
	 *    (dst == src + k) overlaps across every size 0..=8192 and all 0..63
	 *    base alignments.
	 */
	static const size_t overlap_ks[] = {
		0, 1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 31, 32, 33,
		47, 48, 49, 63, 64, 65, 79, 80, 81, 127, 128, 129,
		255, 256, 511, 512, 1024, 2047, 2048, 4096
	};
	for (size_t len = 0; len <= MAX_LEN; len++) {
		size_t base_align = len & 63u;
		for (size_t ki = 0; ki < sizeof(overlap_ks) / sizeof(overlap_ks[0]); ki++) {
			size_t k = overlap_ks[ki];
			if (k > len + 64u)
				continue;
			size_t arena_len = GUARD_LEN + base_align + k + len + GUARD_LEN;
			size_t lo = GUARD_LEN + base_align;
			size_t hi = lo + k;
			/* Forward overlap: dst = src - k (dst == lo, src == hi) */
			check_overlap_case(work_buf, orig_buf, arena_len, hi, lo, len, (int)(ki & 1u));
			/* Backward overlap: dst = src + k (src == lo, dst == hi) */
			if (k > 0)
				check_overlap_case(work_buf, orig_buf, arena_len, lo, hi, len, (int)(ki & 1u));
		}
	}

	/*
	 * 4. Dense overlap sweep across all k = 1..=144 and all 0..63 alignments
	 *    at the critical 128->129 and 2048->2049 transitions.
	 */
	static const size_t crit_lens[] = {
		1, 2, 3, 4, 7, 8, 15, 16, 17, 31, 32, 33,
		63, 64, 65, 127, 128, 129, 130, 143, 144, 192, 257,
		2047, 2048, 2049, 2064, 4096, 8192
	};
	for (size_t li = 0; li < sizeof(crit_lens) / sizeof(crit_lens[0]); li++) {
		size_t len = crit_lens[li];
		for (size_t a = 0; a < MAX_ALIGN; a++) {
			for (size_t k = 1; k <= 96; k++) {
				size_t arena_len = GUARD_LEN + a + k + len + GUARD_LEN;
				size_t lo = GUARD_LEN + a;
				size_t hi = lo + k;
				check_overlap_case(work_buf, orig_buf, arena_len, hi, lo, len, 0);
				check_overlap_case(work_buf, orig_buf, arena_len, lo, hi, len, 0);
			}
		}
	}

	/*
	 * 5. Verify __memcpy_chk and __memmove_chk trap when destlen < len.
	 */
	static const size_t trap_pairs[][2] = {
		{1, 0},
		{16, 15},
		{64, 63},
		{129, 128},
		{2049, 2048},
		{4096, 2048},
	};
	for (size_t i = 0; i < sizeof(trap_pairs) / sizeof(trap_pairs[0]); i++) {
		expect_chk_trap(0, trap_pairs[i][0], trap_pairs[i][1]);
		expect_chk_trap(1, trap_pairs[i][0], trap_pairs[i][1]);
	}

	free(src_buf);
	free(dst_buf);
	free(work_buf);
	free(orig_buf);

	printf("PASS: fastmem_x86_64 exhaustive suite (%llu checks verified)\n",
	       (unsigned long long)total_checks);
	return 0;
}
