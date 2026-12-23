/* 衡的运行时：很小的一层 C，负责启动、输出缓冲、浮点文本、panic 与线程原语。
   其余的标准库都用衡自己写。 */
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/futex.h>
#include <locale.h>
#include <math.h>
#include <netdb.h>
#include <netinet/tcp.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/resource.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

typedef int64_t i64;
typedef uint64_t u64;
typedef unsigned char u8;

const char zst[16] __attribute__((aligned(16))) = {0};
static int g_argc;
static char **g_argv;
static int g_test = -1;

/* ---------------------------------------------------------------- 输出 */

static struct { pthread_mutex_t lock; size_t len; int tty; char buf[1 << 16]; } out = { PTHREAD_MUTEX_INITIALIZER, 0, 0, {0} };

bool rt_lang_zh(void);
i64 rt_strerror(int e, char *o, i64 cap);
/* 标准输出（错误）写不进去。对方已经关闭管道：照惯例安静地结束，例如 `程序 | head`。
   磁盘满了之类：说出来，不能悄悄丢掉内容 */
static void write_failed(int fd) {
    int e = errno;
    if (e == EPIPE) { signal(SIGPIPE, SIG_DFL); raise(SIGPIPE); }
    if (fd != 1 || e == EBADF) return;
    char m[256];
    size_t k = (size_t)sprintf(m, "%s", rt_lang_zh() ? "无法写入标准输出：" : "cannot write to standard output: ");
    k += (size_t)rt_strerror(e, m + k, 160);
    m[k++] = '\n';
    if (write(2, m, k) < 0) {}
    _exit(101);
}
static void write_all(int fd, const char *p, size_t n) {
    while (n > 0) {
        ssize_t k = write(fd, p, n);
        if (k < 0) { if (errno == EINTR) continue; if (errno == EAGAIN) { usleep(1000); continue; } write_failed(fd); return; }
        p += k; n -= (size_t)k;
    }
}
static void flush_locked(void) { size_t n = out.len; out.len = 0; write_all(1, out.buf, n); }
void rt_flush(void) { pthread_mutex_lock(&out.lock); flush_locked(); pthread_mutex_unlock(&out.lock); }
void rt_print(int fd, const char *p, i64 n) {
    if (fd != 1) { rt_flush(); write_all(fd, p, (size_t)n); return; }
    pthread_mutex_lock(&out.lock);
    if ((size_t)n > sizeof out.buf - out.len) flush_locked();
    if ((size_t)n >= sizeof out.buf) write_all(1, p, (size_t)n);
    else { memcpy(out.buf + out.len, p, (size_t)n); out.len += (size_t)n; if (out.tty && memchr(p, '\n', (size_t)n)) flush_locked(); }
    pthread_mutex_unlock(&out.lock);
}
/* 每个线程缓存一块格式化用的缓冲区 */
static __thread char *cache_p;
static __thread i64 cache_cap;
char *rt_buf_take(i64 *cap) {
    char *p = cache_p;
    if (p) { *cap = cache_cap; cache_p = 0; return p; }
    *cap = 256;
    p = malloc(256);
    if (!p) abort();
    return p;
}
void rt_buf_give(char *p, i64 cap) {
    if (cache_p || cap > (1 << 16)) { if (cap > 0) free(p); return; }
    cache_p = p; cache_cap = cap;
}

/* ---------------------------------------------------------------- panic */

bool rt_lang_zh(void) {
    static int cached = -1;
    if (cached < 0) {
        const char *keys[] = {"HENG_LANG", "LC_ALL", "LC_MESSAGES", "LANG"};
        int r = 0;
        for (int i = 0; i < 4; i++) { const char *v = getenv(keys[i]); if (v && *v) { r = (v[0] | 32) == 'z' && (v[1] | 32) == 'h'; break; } }
        cached = r;
    }
    return cached;
}
static atomic_flag panicking = ATOMIC_FLAG_INIT;
_Noreturn void rt_exit(int code) { rt_flush(); _exit(code); }
__attribute__((noinline)) _Noreturn void rt_panic(const char *p, i64 n, const char *loc) {
    /* 两个线程同时 panic 时只报告第一个 */
    if (atomic_flag_test_and_set(&panicking)) for (;;) pause();
    if (pthread_mutex_trylock(&out.lock) == 0) { flush_locked(); pthread_mutex_unlock(&out.lock); }
    int color = isatty(2);
    char head[64];
    int h = snprintf(head, sizeof head, color ? "\x1b[1;31mpanic:\x1b[0m " : "panic: ");
    size_t ll = strlen(loc);
    char *m = malloc((size_t)n + ll + 128);
    if (m) {
        size_t k = 0;
        memcpy(m, head, (size_t)h); k += (size_t)h;
        memcpy(m + k, p, (size_t)n); k += (size_t)n;
        k += (size_t)sprintf(m + k, "\n  --> %s\n", loc);
        write_all(2, m, k);
    }
    _exit(101);
}
static char alt_stack[64 * 1024];
static void on_segv(int sig, siginfo_t *si, void *ctx) {
    (void)ctx;
    /* 故障地址在栈附近：多半是无限递归 */
    char here;
    uintptr_t a = (uintptr_t)si->si_addr;
    pthread_attr_t at;
    void *lo = 0; size_t size = 0;
    int overflow = 0;
    if (sig == SIGSEGV && pthread_getattr_np(pthread_self(), &at) == 0) {
        pthread_attr_getstack(&at, &lo, &size);
        pthread_attr_destroy(&at);
        overflow = a < (uintptr_t)lo + 65536 && a + (1 << 20) > (uintptr_t)lo;
        struct rlimit rl;
        /* 主线程的栈按需增长 */
        if (!overflow && getrlimit(RLIMIT_STACK, &rl) == 0 && rl.rlim_cur != RLIM_INFINITY) { uintptr_t top = (uintptr_t)lo + size; uintptr_t low = top - rl.rlim_cur; overflow = a < low + 65536 && a + (1 << 20) > low; }
    }
    (void)here;
    const char *m = overflow ? (rt_lang_zh() ? "panic: 栈溢出（是不是有无穷递归？）\n" : "panic: stack overflow (infinite recursion?)\n")
        : (rt_lang_zh() ? "panic: 非法的内存访问（问题出在 unsafe 代码或外部库里）\n" : "panic: invalid memory access (the bug is in unsafe code or a foreign library)\n");
    size_t n = out.len;
    if (n <= sizeof out.buf) { out.len = 0; write_all(1, out.buf, n); }
    write_all(2, m, strlen(m));
    _exit(overflow ? 101 : 139);
}

/* ---------------------------------------------------------------- 启动与退出 */

void rt_start(int argc, char **argv) {
    g_argc = argc; g_argv = argv;
    if (!setlocale(LC_CTYPE, "C.UTF-8")) setlocale(LC_CTYPE, "en_US.UTF-8");
    // 调试器设置 HENG_LINE_BUFFERED，让输出与单步同步出现
    out.tty = isatty(1) || getenv("HENG_LINE_BUFFERED") != NULL;
    stack_t ss = { .ss_sp = alt_stack, .ss_size = sizeof alt_stack };
    sigaltstack(&ss, 0);
    struct sigaction sa;
    memset(&sa, 0, sizeof sa);
    sa.sa_sigaction = on_segv;
    sa.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigaction(SIGSEGV, &sa, 0);
    sigaction(SIGBUS, &sa, 0);
    /* 网络连接或管道的另一端关闭时，写入返回错误，而不是结束整个程序 */
    signal(SIGPIPE, SIG_IGN);
    const char *t = getenv("HENG_TEST_INDEX");
    if (t) g_test = atoi(t);
}
void rt_finish(void) { rt_flush(); }
i64 rt_test_number(void) { return g_test; }
i64 rt_argc(void) { return g_argc; }
const char *rt_argv(i64 i) { return g_argv[i]; }

/* 惰性常量：0 未开始，1 进行中，2 完成 */
static __thread int in_once;
int rt_once_begin(_Atomic int *o) {
    int z = 0;
    if (atomic_compare_exchange_strong(o, &z, 1)) { in_once++; return 1; }
    int spins = 0;
    while (atomic_load(o) != 2) {
        if (in_once && spins > 100000) { const char *m = rt_lang_zh() ? "常量的初始值依赖了它自己" : "the initial value of a constant depends on itself"; rt_panic(m, (i64)strlen(m), "const"); }
        spins++;
        struct timespec ts = {0, 20000}; nanosleep(&ts, 0);
    }
    return 0;
}
void rt_once_end(_Atomic int *o) { in_once--; atomic_store(o, 2); }

/* ---------------------------------------------------------------- 文本 */

/* 第一个不合法字节的位置；全部合法则为 -1 */
i64 rt_utf8_error(const u8 *p, i64 n) {
    i64 i = 0;
    while (i < n) {
        if (i + 8 <= n) { u64 w; memcpy(&w, p + i, 8); if (!(w & 0x8080808080808080ull)) { i += 8; continue; } }
        u8 c = p[i];
        if (c < 0x80) { i++; continue; }
        int k; unsigned lo = 0x80, hi = 0xBF;
        if (c >= 0xC2 && c <= 0xDF) k = 1;
        else if (c >= 0xE0 && c <= 0xEF) { k = 2; if (c == 0xE0) lo = 0xA0; if (c == 0xED) hi = 0x9F; }
        else if (c >= 0xF0 && c <= 0xF4) { k = 3; if (c == 0xF0) lo = 0x90; if (c == 0xF4) hi = 0x8F; }
        else return i;
        if (i + k >= n + 0 && i + k > n - 1) return i;
        if (p[i + 1] < lo || p[i + 1] > hi) return i;
        for (int j = 2; j <= k; j++) if ((p[i + j] & 0xC0) != 0x80) return i;
        i += k + 1;
    }
    return -1;
}

static const double pow10d[] = {1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22};
static i64 put_u64(char *p, u64 v) { char t[24]; int n = 0; do { t[n++] = (char)('0' + v % 10); v /= 10; } while (v); for (int i = 0; i < n; i++) p[i] = t[n - 1 - i]; return n; }

/* 固定小数位数，正确舍入。小而常见的情况用整数运算，其余交给 snprintf。 */
static i64 fixed(char *o, double x, int prec) {
    i64 k = 0;
    if (prec <= 9) {
        double a = fabs(x), s = pow10d[prec], p = a * s;
        if (p < 4e15) {
            double e = fma(a, s, -p), f = floor(p), d = (p - f) - 0.5;
            u64 v = (u64)f;
            if (d > 0 || (d == 0 && (e > 0 || (e == 0 && (v & 1))))) v++;
            if (signbit(x)) o[k++] = '-';
            u64 ip = v, fp = 0;
            if (prec) { u64 m = (u64)s; ip = v / m; fp = v % m; }
            k += put_u64(o + k, ip);
            if (prec) { o[k++] = '.'; for (int i = prec - 1; i >= 0; i--) { o[k + i] = (char)('0' + fp % 10); fp /= 10; } k += prec; }
            return k;
        }
    }
    return snprintf(o, 390, "%.*f", prec > 60 ? 60 : prec, x);
}
/* 能还原出同一个浮点数的最短写法 */
static i64 shortest(char *o, double x, int single) {
    i64 k = 0;
    double a = fabs(x);
    if (signbit(x)) o[k++] = '-';
    if (a == 0) { memcpy(o + k, "0.0", 3); return k + 3; }
    if (!single && a < 1e15 && a >= 1e-5) {
        /* 逐个尝试小数位数：m / 10^d 恰好舍入到 x 就是答案 */
        for (int d = 0; d <= 17; d++) {
            double m = rint(a * pow10d[d]);
            if (m >= 9007199254740992.0) break;
            if (m / pow10d[d] == a) {
                u64 v = (u64)m;
                if (a < 1e-4) break;
                char t[24]; i64 n = put_u64(t, v);
                if (d == 0) { memcpy(o + k, t, (size_t)n); k += n; memcpy(o + k, ".0", 2); return k + 2; }
                if (n <= d) { o[k++] = '0'; o[k++] = '.'; for (i64 i = n; i < d; i++) o[k++] = '0'; memcpy(o + k, t, (size_t)n); return k + n; }
                memcpy(o + k, t, (size_t)(n - d)); k += n - d; o[k++] = '.'; memcpy(o + k, t + n - d, (size_t)d); return k + d;
            }
        }
    }
    char t[40];
    int lo = single ? 6 : 15, hi = single ? 9 : 17;
    if (a < (single ? 1.2e-38 : 2.3e-308)) lo = 1;
    for (int p = lo; p <= hi; p++) {
        snprintf(t, sizeof t, "%.*e", p - 1, a);
        if (single ? strtof(t, 0) == (float)a : strtod(t, 0) == a) break;
    }
    /* t 形如 d.ddde±xx：取出有效数字和指数，重新排版 */
    char dg[24]; int nd = 0; char *e = strchr(t, 'e');
    for (char *q = t; q < e; q++) if (*q != '.') dg[nd++] = *q;
    while (nd > 1 && dg[nd - 1] == '0') nd--;
    int ex = atoi(e + 1);
    if (ex < -4 || ex >= 16) {
        o[k++] = dg[0];
        if (nd > 1) { o[k++] = '.'; memcpy(o + k, dg + 1, (size_t)nd - 1); k += nd - 1; }
        return k + sprintf(o + k, "e%d", ex);
    }
    if (ex < 0) { o[k++] = '0'; o[k++] = '.'; for (int i = -1; i > ex; i--) o[k++] = '0'; memcpy(o + k, dg, (size_t)nd); return k + nd; }
    for (int i = 0; i <= ex; i++) o[k++] = i < nd ? dg[i] : '0';
    o[k++] = '.';
    if (nd <= ex + 1) o[k++] = '0'; else { memcpy(o + k, dg + ex + 1, (size_t)(nd - ex - 1)); k += nd - ex - 1; }
    return k;
}
i64 rt_fmt_float(char *o, double x, i64 prec, int kind, int single) {
    if (isnan(x)) { memcpy(o, "nan", 3); return 3; }
    if (isinf(x)) { i64 k = 0; if (x < 0) o[k++] = '-'; memcpy(o + k, "inf", 3); return k + 3; }
    switch (kind) {
    case 'e': return snprintf(o, 390, "%.*e", prec < 0 ? 6 : (int)(prec > 60 ? 60 : prec), x);
    case 'g': return snprintf(o, 390, "%.*g", prec < 0 ? 6 : (int)(prec > 60 ? 60 : prec), x);
    case 'f': case '%': return fixed(o, x, prec < 0 ? 6 : (int)prec);
    default: return prec >= 0 ? fixed(o, x, (int)prec) : shortest(o, x, single);
    }
}
double rt_parse_float(const char *p, i64 n, i64 *ok) {
    char small[64], *b = small;
    *ok = 0;
    if (n <= 0) return 0;
    if (n >= 64) { b = malloc((size_t)n + 1); if (!b) return 0; }
    i64 k = 0;
    int digit = 0, bad = 0;
    for (i64 i = 0; i < n; i++) {
        char c = p[i];
        if (c >= '0' && c <= '9') digit = 1;
        else if (c == '_' && i > 0 && i + 1 < n) continue;
        else if (c != '.' && c != 'e' && c != 'E' && c != '+' && c != '-') bad = 1;
        b[k++] = c;
    }
    b[k] = 0;
    char *q = b + (b[0] == '-' || b[0] == '+');
    double r = 0;
    if (!strcmp(q, "inf") || !strcmp(q, "nan")) { r = q[0] == 'i' ? INFINITY : NAN; if (b[0] == '-') r = -r; *ok = 1; }
    else if (digit && !bad) { char *end; r = strtod(b, &end); *ok = *end == 0; }
    if (b != small) free(b);
    return r;
}

/* ---------------------------------------------------------------- 杂项 */

u64 rt_random_u64(void) { u64 v; int fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC); if (fd < 0 || read(fd, &v, 8) != 8) { struct timespec t; clock_gettime(CLOCK_REALTIME, &t); v = (u64)t.tv_nsec * 0x9E3779B97F4A7C15ull ^ (u64)t.tv_sec ^ (u64)getpid() << 32; } if (fd >= 0) close(fd); return v; }
u64 rt_seed(void) {
    static _Atomic u64 seed;
    u64 s = atomic_load_explicit(&seed, memory_order_relaxed);
    if (!s) { u64 n = rt_random_u64() | 1, z = 0; s = atomic_compare_exchange_strong(&seed, &z, n) ? n : z; }
    return s;
}
i64 rt_errno(void) { return errno; }

/* 系统错误的说明；常见的几种给出中文 */
i64 rt_strerror(int e, char *o, i64 cap) {
    const char *zh = 0;
    if (rt_lang_zh()) switch (e) {
        case ENOENT: zh = "文件或目录不存在"; break;
        case EACCES: case EPERM: zh = "没有权限"; break;
        case EEXIST: zh = "已经存在"; break;
        case ENOTDIR: zh = "不是目录"; break;
        case EISDIR: zh = "是一个目录"; break;
        case ENOTEMPTY: zh = "目录不是空的"; break;
        case ENOSPC: zh = "磁盘空间不足"; break;
        case EMFILE: case ENFILE: zh = "打开的文件太多"; break;
        case ECONNREFUSED: zh = "连接被拒绝"; break;
        case ETIMEDOUT: zh = "等待超时"; break;
        case EADDRINUSE: zh = "地址已被占用"; break;
        case EPIPE: case ECONNRESET: zh = "连接已断开"; break;
        case EINVAL: zh = "参数无效"; break;
        default: break;
    }
    char tmp[128];
    const char *m = zh ? zh : strerror_r(e, tmp, sizeof tmp);
    i64 n = (i64)strlen(m);
    if (n > cap) n = cap;
    memcpy(o, m, (size_t)n);
    return n;
}

/* ---------------------------------------------------------------- 文件系统 */

/* mode：0 读，1 覆盖写，2 追加，3 读写，4 仅当不存在时创建 */
int rt_open(const char *path, i64 mode) {
    static const int fl[] = {O_RDONLY, O_WRONLY | O_CREAT | O_TRUNC, O_WRONLY | O_CREAT | O_APPEND, O_RDWR | O_CREAT, O_WRONLY | O_CREAT | O_EXCL};
    int fd;
    do fd = open(path, fl[mode] | O_CLOEXEC, 0666); while (fd < 0 && errno == EINTR);
    return fd;
}
/* 普通文件里还没读的字节数；管道、终端等返回 0 */
i64 rt_unread(int fd) {
    struct stat s;
    if (fstat(fd, &s) != 0 || !S_ISREG(s.st_mode)) return 0;
    off_t at = lseek(fd, 0, SEEK_CUR);
    return at < 0 || at >= s.st_size ? 0 : (i64)(s.st_size - at);
}
/* 读写暂时不能进行。描述符被别的程序设成了非阻塞（多见于终端）：等到可以；否则就是设定的超时到了 */
static int wait_ready(int fd, short what) {
    if (errno == EINTR) return 1;
    if (errno != EAGAIN) return 0;
    if (!(fcntl(fd, F_GETFL) & O_NONBLOCK)) { errno = ETIMEDOUT; return 0; }
    struct pollfd f = {fd, what, 0};
    return poll(&f, 1, -1) >= 0 || errno == EINTR;
}
i64 rt_read(int fd, void *p, i64 n) { ssize_t k; do k = read(fd, p, (size_t)n); while (k < 0 && wait_ready(fd, POLLIN)); return k; }
i64 rt_write(int fd, const char *p, i64 n) {
    if (fd == 1) { rt_print(1, p, n); return n; }
    i64 done = 0;
    while (done < n) { ssize_t k = write(fd, p + done, (size_t)(n - done)); if (k >= 0) done += k; else if (!wait_ready(fd, POLLOUT)) return -1; }
    return done;
}
/* out：类型(0 文件 1 目录 2 链接 3 其他)、大小、修改时间(纳秒)、权限 */
int rt_stat(const char *path, int follow, i64 *o) {
    struct stat st;
    if ((follow ? stat(path, &st) : lstat(path, &st)) != 0) return -1;
    o[0] = S_ISREG(st.st_mode) ? 0 : S_ISDIR(st.st_mode) ? 1 : S_ISLNK(st.st_mode) ? 2 : 3;
    o[1] = st.st_size;
    o[2] = (i64)st.st_mtim.tv_sec * 1000000000 + st.st_mtim.tv_nsec;
    o[3] = st.st_mode & 07777;
    return 0;
}
void *rt_dir_open(const char *path) { return opendir(path); }
/* 下一个条目的名字；结束时返回空指针 */
const char *rt_dir_next(void *d) {
    for (;;) {
        struct dirent *e = readdir(d);
        if (!e) return 0;
        if (e->d_name[0] == '.' && (e->d_name[1] == 0 || (e->d_name[1] == '.' && e->d_name[2] == 0))) continue;
        return e->d_name;
    }
}
void rt_dir_close(void *d) { closedir(d); }

/* ---------------------------------------------------------------- 时间 */

i64 rt_clock(int realtime) { struct timespec t; clock_gettime(realtime ? CLOCK_REALTIME : CLOCK_MONOTONIC, &t); return (i64)t.tv_sec * 1000000000 + t.tv_nsec; }
void rt_sleep(i64 ns) { struct timespec t = {ns / 1000000000, ns % 1000000000}; rt_flush(); while (nanosleep(&t, &t) != 0 && errno == EINTR) {} }
/* 某一时刻本地时区相对 UTC 的秒数 */
i64 rt_local_offset(i64 unix_s) { time_t t = unix_s; struct tm m; return localtime_r(&t, &m) ? m.tm_gmtoff : 0; }

/* ---------------------------------------------------------------- 线程 */

/* 衡的闭包值 */
typedef struct { void (*code)(void *); void *env; void (*drop)(void *); } Closure;

i64 rt_cpu_count(void) { cpu_set_t s; if (sched_getaffinity(0, sizeof s, &s) == 0) return CPU_COUNT(&s); long n = sysconf(_SC_NPROCESSORS_ONLN); return n > 0 ? n : 1; }
static void thread_cleanup(void) { free(cache_p); cache_p = 0; }
static void use_alt_stack(void) {
    static __thread char small[16384];
    stack_t ss = { .ss_sp = small, .ss_size = sizeof small };
    sigaltstack(&ss, 0);
}
static void *thread_main(void *p) {
    Closure c = *(Closure *)p;
    free(p);
    use_alt_stack();
    c.code(c.env);
    if (c.drop) c.drop(c.env);
    thread_cleanup();
    return 0;
}
/* 启动一个独立线程，接管闭包；返回句柄，失败为 0 */
u64 rt_thread_start(Closure *f) {
    Closure *c = malloc(sizeof *c);
    if (!c) return 0;
    *c = *f;
    pthread_t t;
    pthread_attr_t a;
    pthread_attr_init(&a);
    pthread_attr_setstacksize(&a, 8 << 20);
    int r = pthread_create(&t, &a, thread_main, c);
    pthread_attr_destroy(&a);
    if (r != 0) { free(c); errno = r; return 0; }
    return (u64)t;
}
i64 rt_thread_id(void) { static __thread char me; return (i64)(intptr_t)&me; }
void rt_thread_join(u64 t) { pthread_join((pthread_t)t, 0); }
void rt_thread_detach(u64 t) { pthread_detach((pthread_t)t); }
static void *parallel_main(void *p) { Closure *c = p; use_alt_stack(); c->code(c->env); thread_cleanup(); return 0; }
/* n 个线程（含当前线程）同时运行同一个闭包，全部结束后返回 */
void rt_parallel(i64 n, Closure *f) {
    pthread_t t[256];
    if (n > 256) n = 256;
    i64 k = 0;
    for (; k + 1 < n; k++) if (pthread_create(&t[k], 0, parallel_main, f) != 0) break;
    f->code(f->env);
    while (k > 0) pthread_join(t[--k], 0);
}
/* 只比较低 32 位（小端） */
void rt_futex_wait(i64 *p, i64 old) { syscall(SYS_futex, (int *)p, FUTEX_WAIT_PRIVATE, (int)old, 0, 0, 0); }
void rt_futex_wake(i64 *p, i64 n) { syscall(SYS_futex, (int *)p, FUTEX_WAKE_PRIVATE, n > INT32_MAX ? INT32_MAX : (int)n, 0, 0, 0); }

/* ---------------------------------------------------------------- 进程 */

/* fds：三个位置，-1 继承，-2 丢弃，-3 建管道（返回时换成父进程这一端） */
i64 rt_spawn(const char *const *argv, const char *const *env, i64 nenv, const char *cwd, int *fds) {
    int p[3][2], err[2] = {-1, -1};
    rt_flush();
    for (int i = 0; i < 3; i++) p[i][0] = p[i][1] = -1;
    pid_t pid = -1;
    int ok = 1;
    for (int i = 0; i < 3; i++) if (fds[i] == -3 && pipe2(p[i], O_CLOEXEC) != 0) ok = 0;
    if (ok && pipe2(err, O_CLOEXEC) == 0) pid = fork();
    if (pid < 0) {
        int e = errno;
        for (int i = 0; i < 3; i++) if (p[i][0] >= 0) { close(p[i][0]); close(p[i][1]); }
        if (err[0] >= 0) { close(err[0]); close(err[1]); }
        errno = e;
        return -1;
    }
    if (pid == 0) {
        for (int i = 0; i < 3; i++) {
            if (fds[i] == -3) dup2(p[i][i == 0 ? 0 : 1], i);
            else if (fds[i] == -2) { int n = open("/dev/null", i == 0 ? O_RDONLY : O_WRONLY); dup2(n, i); }
        }
        for (i64 i = 0; i < nenv; i += 2) setenv(env[i], env[i + 1], 1);
        if (cwd && chdir(cwd) != 0) goto bad;
        signal(SIGPIPE, SIG_DFL);
        execvp(argv[0], (char *const *)argv);
    bad:;
        int e = errno;
        if (write(err[1], &e, sizeof e) < 0) {}
        _exit(127);
    }
    close(err[1]);
    for (int i = 0; i < 3; i++) if (fds[i] == -3) { close(p[i][i == 0 ? 0 : 1]); fds[i] = p[i][i == 0 ? 1 : 0]; }
    int e = 0;
    ssize_t k;
    do k = read(err[0], &e, sizeof e); while (k < 0 && errno == EINTR);
    close(err[0]);
    if (k == sizeof e) { waitpid(pid, 0, 0); for (int i = 0; i < 3; i++) if (p[i][0] >= 0) close(fds[i]); errno = e; return -1; }
    return pid;
}
/* 退出码；被信号终止时为 -信号；nohang 且仍在运行时为 -1000 */
i64 rt_wait(i64 pid, int nohang) {
    int st;
    pid_t r;
    do r = waitpid((pid_t)pid, &st, nohang ? WNOHANG : 0); while (r < 0 && errno == EINTR);
    if (r == 0) return -1000;
    if (r < 0) return -1001;
    return WIFEXITED(st) ? WEXITSTATUS(st) : -WTERMSIG(st);
}
/* 等待两个描述符之一可读：返回位掩码 */
i64 rt_poll2(int a, int b) {
    struct pollfd f[2] = {{a, POLLIN, 0}, {b, POLLIN, 0}};
    int r;
    do r = poll(f, 2, -1); while (r < 0 && errno == EINTR);
    return (f[0].revents ? 1 : 0) | (f[1].revents ? 2 : 0);
}

/* ---------------------------------------------------------------- 网络 */

static int gai_errno(int r) { return r == EAI_SYSTEM ? errno : r == EAI_NONAME ? ENOENT : EHOSTUNREACH; }
int rt_tcp_connect(const char *host, const char *port, i64 timeout_ms) {
    struct addrinfo h, *l, *a;
    memset(&h, 0, sizeof h);
    h.ai_socktype = SOCK_STREAM;
    int r = getaddrinfo(host, port, &h, &l);
    if (r) { errno = gai_errno(r); return -1; }
    int fd = -1, e = ECONNREFUSED;
    for (a = l; a; a = a->ai_next) {
        fd = socket(a->ai_family, a->ai_socktype | SOCK_CLOEXEC | SOCK_NONBLOCK, a->ai_protocol);
        if (fd < 0) { e = errno; continue; }
        if (connect(fd, a->ai_addr, a->ai_addrlen) != 0) {
            e = errno;
            if (e == EINPROGRESS) {
                struct pollfd p = {fd, POLLOUT, 0};
                int k;
                do k = poll(&p, 1, timeout_ms <= 0 ? -1 : timeout_ms > INT32_MAX ? INT32_MAX : (int)timeout_ms); while (k < 0 && errno == EINTR);
                socklen_t n = sizeof e;
                if (k == 0) e = ETIMEDOUT; else getsockopt(fd, SOL_SOCKET, SO_ERROR, &e, &n);
            }
            if (e) { close(fd); fd = -1; continue; }
        }
        fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) & ~O_NONBLOCK);
        int one = 1;
        setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one);
        break;
    }
    freeaddrinfo(l);
    if (fd < 0) errno = e;
    return fd;
}
int rt_tcp_listen(const char *host, const char *port) {
    struct addrinfo h, *l;
    memset(&h, 0, sizeof h);
    h.ai_socktype = SOCK_STREAM;
    h.ai_flags = AI_PASSIVE;
    int r = getaddrinfo(*host ? host : 0, port, &h, &l);
    if (r) { errno = gai_errno(r); return -1; }
    int fd = socket(l->ai_family, l->ai_socktype | SOCK_CLOEXEC, l->ai_protocol), one = 1;
    if (fd >= 0) {
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, sizeof one);
        if (bind(fd, l->ai_addr, l->ai_addrlen) != 0 || listen(fd, 128) != 0) { int e = errno; close(fd); errno = e; fd = -1; }
    }
    int e = errno;
    freeaddrinfo(l);
    errno = e;
    return fd;
}
int rt_tcp_accept(int fd) { int r; do r = accept4(fd, 0, 0, SOCK_CLOEXEC); while (r < 0 && errno == EINTR); if (r >= 0) { int one = 1; setsockopt(r, IPPROTO_TCP, TCP_NODELAY, &one, sizeof one); } return r; }
/* 本端或对端地址写成 "ip:端口" */
i64 rt_tcp_address(int fd, int peer, char *o, i64 cap) {
    struct sockaddr_storage s;
    socklen_t n = sizeof s;
    if ((peer ? getpeername(fd, (struct sockaddr *)&s, &n) : getsockname(fd, (struct sockaddr *)&s, &n)) != 0) return -1;
    char h[64], p[16];
    if (getnameinfo((struct sockaddr *)&s, n, h, sizeof h, p, sizeof p, NI_NUMERICHOST | NI_NUMERICSERV) != 0) return -1;
    return snprintf(o, (size_t)cap, s.ss_family == AF_INET6 ? "[%s]:%s" : "%s:%s", h, p);
}
void rt_set_timeout(int fd, i64 ms) { struct timeval t = {ms / 1000, (ms % 1000) * 1000}; setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &t, sizeof t); setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &t, sizeof t); }
