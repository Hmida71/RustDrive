/*
 * RustDrive - direct-upload drive, mounted as a real local disk with WinFsp.
 *
 * Cache mode keeps using rclone + WinFsp. Direct mode ("direto") uses this
 * small FUSE file system instead of a mapped WebDAV network drive:
 *   - metadata (stat / list) comes from the Rust index through rd_fuse_*;
 *   - reads are loopback HTTP GET with Range;
 *   - writes are a loopback HTTP PUT whose body is streamed to the RustDrive
 *     server while the Windows copy is still running. The server pauses reading
 *     when Telegram is behind, TCP blocks our send and the bounded reorder
 *     window blocks Explorer's writes, so the copy moves at upload speed.
 */
#define WIN32_LEAN_AND_MEAN
#define _WIN32_WINNT 0x0601
#include <winsock2.h>
#include <ws2tcpip.h>
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <stdarg.h>
#include <string.h>
#include <ctype.h>
#include <fuse.h>

#ifndef S_IFMT
#define S_IFMT 0170000
#define S_IFDIR 0040000
#define S_IFREG 0100000
#endif
#ifndef ENOENT
#define ENOENT 2
#define EIO 5
#define EACCES 13
#define EEXIST 17
#define ENOTDIR 20
#define EISDIR 21
#define EINVAL 22
#define ENOSPC 28
#define ENOSYS 38
#define ENOTEMPTY 39
#endif

#define RD_WINDOW (8u * 1024 * 1024) /* bytes allowed ahead of the sender */
#define RD_SEND_CHUNK (256u * 1024)
#define RD_READAHEAD (8u * 1024 * 1024) /* read-ahead cache per open file */

/* Random per-run secret shared with the Rust loopback server. */
static char g_token[128];

/* ---------- Rust callbacks ---------- */
typedef struct {
    int exists;
    int is_dir;
    long long size;
    long long mtime_ms;
    long long ctime_ms;
} wd_fuse_stat_t;
typedef void (*rd_name_cb)(const char *name, void *ctx);
extern int rd_fuse_stat(const char *path, wd_fuse_stat_t *out);
extern int rd_fuse_list(const char *path, rd_name_cb cb, void *ctx);
extern void rd_fuse_log(const char *msg);

static void flogf(const char *fmt, ...) {
    char buf[1024];
    va_list ap;
    va_start(ap, fmt);
    _vsnprintf(buf, sizeof(buf) - 1, fmt, ap);
    va_end(ap);
    buf[sizeof(buf) - 1] = 0;
    rd_fuse_log(buf);
}

static int dbg_on(void) {
    static int v = -1;
    if (v < 0) v = getenv("RUSTDRIVE_FUSE_DEBUG") ? 1 : 0;
    return v;
}
#define DBG(...) do { if (dbg_on()) flogf(__VA_ARGS__); } while (0)

/* ---------- WinSock / HTTP helpers ---------- */
static void ensure_wsa(void) {
    static LONG done = 0;
    if (InterlockedCompareExchange(&done, 1, 0) == 0) {
        WSADATA wd;
        WSAStartup(MAKEWORD(2, 2), &wd);
    }
}

static SOCKET sock_connect(int port) {
    ensure_wsa();
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    if (s == INVALID_SOCKET) return INVALID_SOCKET;
    struct sockaddr_in a;
    memset(&a, 0, sizeof(a));
    a.sin_family = AF_INET;
    a.sin_port = htons((u_short)port);
    a.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    if (connect(s, (struct sockaddr *)&a, sizeof(a)) == SOCKET_ERROR) {
        closesocket(s);
        return INVALID_SOCKET;
    }
    int one = 1;
    setsockopt(s, IPPROTO_TCP, TCP_NODELAY, (const char *)&one, sizeof(one));
    return s;
}

static int send_all(SOCKET s, const char *buf, size_t len) {
    size_t off = 0;
    while (off < len) {
        int n = send(s, buf + off, (int)((len - off) > 0x100000 ? 0x100000 : (len - off)), 0);
        if (n <= 0) return 0;
        off += (size_t)n;
    }
    return 1;
}

static char *url_enc(const char *path) {
    size_t n = strlen(path);
    char *out = (char *)malloc(n * 3 + 2);
    if (!out) return NULL;
    char *p = out;
    for (size_t i = 0; i < n; i++) {
        unsigned char c = (unsigned char)path[i];
        if (c == '/' || isalnum(c) || c == '-' || c == '_' || c == '.' || c == '~') {
            *p++ = (char)c;
        } else {
            static const char hex[] = "0123456789ABCDEF";
            *p++ = '%';
            *p++ = hex[c >> 4];
            *p++ = hex[c & 15];
        }
    }
    *p = 0;
    return out;
}

typedef struct {
    SOCKET s;
    unsigned char buf[16384];
    int pos;
    int len;
} SockReader;

static int sr_getc(SockReader *r) {
    if (r->pos >= r->len) {
        r->len = recv(r->s, (char *)r->buf, sizeof(r->buf), 0);
        r->pos = 0;
        if (r->len <= 0) return -1;
    }
    return r->buf[r->pos++];
}

static int sr_getline(SockReader *r, char *out, int cap) {
    int n = 0;
    for (;;) {
        int c = sr_getc(r);
        if (c < 0) {
            if (n == 0) return -1;
            break;
        }
        if (c == '\n') break;
        if (c != '\r' && n < cap - 1) out[n++] = (char)c;
    }
    out[n] = 0;
    return n;
}

static int sr_read(SockReader *r, unsigned char *out, int want) {
    int got = 0;
    while (got < want) {
        if (r->pos < r->len) {
            int n = r->len - r->pos;
            if (n > want - got) n = want - got;
            memcpy(out + got, r->buf + r->pos, (size_t)n);
            r->pos += n;
            got += n;
        } else {
            r->len = recv(r->s, (char *)r->buf, sizeof(r->buf), 0);
            r->pos = 0;
            if (r->len <= 0) break;
        }
    }
    return got;
}

static int parse_status(const char *line) {
    if (strncmp(line, "HTTP/", 5) != 0) return 0;
    const char *sp = strchr(line, ' ');
    if (!sp) return 0;
    return atoi(sp + 1);
}

static int read_http_status(SOCKET s) {
    SockReader r;
    memset(&r, 0, sizeof(r));
    r.s = s;
    char line[512];
    if (sr_getline(&r, line, sizeof(line)) < 0) return 0;
    return parse_status(line);
}

/* One request with a small/empty body. Returns HTTP status or 0 on network error. */
static int http_simple(int port, const char *method, const char *path, const char *extra,
                       const void *body, size_t blen) {
    char *enc = url_enc(path);
    if (!enc) return 0;
    char hdr[4608];
    int hl = _snprintf(hdr, sizeof(hdr) - 1,
        "%s %s HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nX-RustDrive-Token: %s\r\nContent-Length: %zu\r\nConnection: close\r\n%s\r\n",
        method, enc, port, g_token, blen, extra ? extra : "");
    free(enc);
    if (hl <= 0) return 0;
    hdr[hl] = 0;
    SOCKET s = sock_connect(port);
    if (s == INVALID_SOCKET) return 0;
    int ok = send_all(s, hdr, (size_t)hl);
    if (ok && blen > 0 && body) ok = send_all(s, (const char *)body, blen);
    int code = ok ? read_http_status(s) : 0;
    closesocket(s);
    return code;
}

/* GET with Range. Returns HTTP status (206/200/4xx) and fills out/outn, or 0 on network error. */
static int http_get_range(int port, const char *path, uint64_t off, size_t len,
                          unsigned char *out, size_t *outn) {
    *outn = 0;
    char *enc = url_enc(path);
    if (!enc) return 0;
    char hdr[1024];
    _snprintf(hdr, sizeof(hdr) - 1,
        "GET %s HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nX-RustDrive-Token: %s\r\nRange: bytes=%llu-%llu\r\nConnection: close\r\n\r\n",
        enc, port, g_token, (unsigned long long)off, (unsigned long long)(off + (len ? len : 1) - 1));
    free(enc);
    SOCKET s = sock_connect(port);
    if (s == INVALID_SOCKET) return 0;
    if (!send_all(s, hdr, strlen(hdr))) {
        closesocket(s);
        return 0;
    }
    SockReader r;
    memset(&r, 0, sizeof(r));
    r.s = s;
    char line[512];
    if (sr_getline(&r, line, sizeof(line)) < 0) {
        closesocket(s);
        return 0;
    }
    int code = parse_status(line);
    int clen = -1;
    for (;;) {
        int n = sr_getline(&r, line, sizeof(line));
        if (n <= 0) break;
        if (_strnicmp(line, "Content-Length:", 15) == 0) clen = atoi(line + 15);
    }
    if (code == 206 || code == 200) {
        if (len > 0) {
            size_t want = len;
            if (clen >= 0 && (size_t)clen < want) want = (size_t)clen;
            *outn = (size_t)sr_read(&r, out, (int)want);
        }
    }
    closesocket(s);
    return code;
}

/* ---------- Pending write files (visible in stat/readdir while still uploading) ---------- */
typedef struct BufChunk {
    uint64_t off;
    size_t len;
    unsigned char *data;
    struct BufChunk *next;
} BufChunk;

typedef struct PendingFile {
    char *path;
    CRITICAL_SECTION cs;
    CONDITION_VARIABLE cv;
    uint64_t size;      /* size reported by getattr */
    uint64_t planned;   /* Content-Length of the live PUT when stream_mode */
    int size_known;
    int needs_commit;   /* file was created/truncated: commit even when empty */
    int spool_mode;
    int spool_dirty;
    int spool_was_truncated;  /* existing file was truncated to 0; old bytes are gone */
    uint64_t spool_size;
    HANDLE spool;
    int stream_mode;
    int sender_done;
    int sender_err;
    int http_status;
    int failed;
    int writer_closed;
    int abort;
    uint64_t existing_size;   /* original remote length for a lazily preloaded spool */
    unsigned char *loaded;    /* one flag per SPOOL_BLOCK that holds valid data */
    uint64_t n_loaded_blocks;
    int committed;
    int commit_result;
    SOCKET sock;
    HANDLE thread;
    uint64_t send_off;
    BufChunk *head;
    struct PendingFile *next;
} PendingFile;

#define SPOOL_BLOCK (256u * 1024)

typedef struct FuseFile {
    uint64_t fh;
    char *path;
    int writable;
    int append;
    PendingFile *pf;
    CRITICAL_SECTION io_cs;
    unsigned char *rcache;
    size_t rcache_len;
    uint64_t rcache_off;
    uint64_t fsize;
    int rcache_valid;
    struct FuseFile *next;
} FuseFile;

static CRITICAL_SECTION g_lock;
static int g_lock_init = 0;
static PendingFile *g_pending = NULL;
static FuseFile *g_files = NULL;
static uint64_t g_next_fh = 1;
static int g_port = 0;
static volatile LONG g_spool_seq = 0;

/* WinFsp dynamic API */
typedef struct fuse_chan *(*fn_fuse_mount)(const char *, struct fuse_args *);
typedef struct fuse *(*fn_fuse_new)(struct fuse_chan *, struct fuse_args *, const struct fuse_operations *, size_t, void *);
typedef int (*fn_fuse_loop_mt)(struct fuse *);
typedef void (*fn_fuse_exit)(struct fuse *);
typedef void (*fn_fuse_unmount)(const char *, struct fuse_chan *);
typedef void (*fn_fuse_destroy)(struct fuse *);
static fn_fuse_mount p_fuse_mount = NULL;
static fn_fuse_new p_fuse_new = NULL;
static fn_fuse_loop_mt p_fuse_loop_mt = NULL;
static fn_fuse_exit p_fuse_exit = NULL;
static fn_fuse_unmount p_fuse_unmount = NULL;
static fn_fuse_destroy p_fuse_destroy = NULL;
static HMODULE g_winfsp = NULL;
static struct fuse_chan *g_ch = NULL;
static struct fuse *g_f = NULL;
static HANDLE g_mount_thread = NULL;
static HANDLE g_ready_evt = NULL;
static HANDLE g_done_evt = NULL;
static volatile LONG g_ready = 0;
static volatile LONG g_done = 0;
static int g_mount_err = 0;
static char g_mount_errmsg[512];
static char g_letter[16];
static int g_mounted = 0;

static void ensure_locks(void) {
    if (!g_lock_init) {
        InitializeCriticalSection(&g_lock);
        g_lock_init = 1;
    }
}

static int path_eq_ci(const char *a, const char *b) {
    while (*a && *b) {
        int ca = tolower((unsigned char)*a++);
        int cb = tolower((unsigned char)*b++);
        if (ca != cb) return 0;
    }
    return *a == 0 && *b == 0;
}

static const char *path_base(const char *p) {
    const char *s = strrchr(p, '/');
    return s ? s + 1 : p;
}

/* Caller holds g_lock. */
static PendingFile *pending_find(const char *path) {
    for (PendingFile *pf = g_pending; pf; pf = pf->next) {
        if (path_eq_ci(pf->path, path)) return pf;
    }
    return NULL;
}

/* Caller holds g_lock. */
static FuseFile *fh_find(uint64_t fh) {
    for (FuseFile *f = g_files; f; f = f->next) {
        if (f->fh == fh) return f;
    }
    return NULL;
}

/* ---------- Reorder window ---------- */
static BufChunk *chunk_make(uint64_t off, const unsigned char *data, size_t len) {
    BufChunk *c = (BufChunk *)malloc(sizeof(*c));
    if (!c) return NULL;
    c->data = (unsigned char *)malloc(len ? len : 1);
    if (!c->data) {
        free(c);
        return NULL;
    }
    if (len) memcpy(c->data, data, len);
    c->off = off;
    c->len = len;
    c->next = NULL;
    return c;
}

static BufChunk *chunk_piece(const BufChunk *c, uint64_t s, uint64_t e) {
    if (e <= s) return NULL;
    return chunk_make(s, c->data + (s - c->off), (size_t)(e - s));
}

static void chunk_put_sorted(BufChunk **head, BufChunk *nc) {
    while (*head && (*head)->off < nc->off) head = &(*head)->next;
    nc->next = *head;
    *head = nc;
}

static void chunks_clear(PendingFile *pf) {
    BufChunk *c = pf->head;
    while (c) {
        BufChunk *n = c->next;
        free(c->data);
        free(c);
        c = n;
    }
    pf->head = NULL;
}

/* Caller holds pf->cs. Replaces bytes in [off, off+len) (may overwrite buffered data). */
static int chunk_insert(PendingFile *pf, uint64_t off, const unsigned char *data, size_t len) {
    uint64_t end = off + len;
    BufChunk *kept = NULL, **tail = &kept;
    BufChunk *c = pf->head;
    while (c) {
        BufChunk *next = c->next;
        uint64_t cs = c->off, ce = cs + c->len;
        if (cs < off) {
            uint64_t e = ce < off ? ce : off;
            BufChunk *p = chunk_piece(c, cs, e);
            if (p) {
                *tail = p;
                tail = &p->next;
            }
        }
        if (ce > end) {
            uint64_t s = cs > end ? cs : end;
            BufChunk *p = chunk_piece(c, s, ce);
            if (p) {
                *tail = p;
                tail = &p->next;
            }
        }
        free(c->data);
        free(c);
        c = next;
    }
    BufChunk *nc = chunk_make(off, data, len);
    if (!nc) {
        pf->head = kept;
        return 0;
    }
    chunk_put_sorted(&kept, nc);
    pf->head = kept;
    return 1;
}

/* ---------- HTTP PUT streaming ---------- */
static SOCKET put_open(int port, const char *path, uint64_t total) {
    char *enc = url_enc(path);
    if (!enc) return INVALID_SOCKET;
    char hdr[1024];
    _snprintf(hdr, sizeof(hdr) - 1,
        "PUT %s HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nX-RustDrive-Token: %s\r\nContent-Length: %llu\r\nConnection: close\r\n\r\n",
        enc, port, g_token, (unsigned long long)total);
    free(enc);
    SOCKET s = sock_connect(port);
    if (s == INVALID_SOCKET) return INVALID_SOCKET;
    if (!send_all(s, hdr, strlen(hdr))) {
        closesocket(s);
        return INVALID_SOCKET;
    }
    return s;
}

static void stream_abort_locked(PendingFile *pf) {
    pf->abort = 1;
    if (pf->sock != INVALID_SOCKET) shutdown(pf->sock, SD_BOTH);
    WakeAllConditionVariable(&pf->cv);
}

static DWORD WINAPI sender_thread(LPVOID arg) {
    PendingFile *pf = (PendingFile *)arg;
    SOCKET s = pf->sock;
    unsigned char *sbuf = (unsigned char *)malloc(RD_SEND_CHUNK);
    int err = sbuf ? 0 : -EIO;

    EnterCriticalSection(&pf->cs);
    while (!err && !pf->abort && pf->send_off < pf->planned) {
        if (pf->head && pf->head->off == pf->send_off) {
            BufChunk *c = pf->head;
            size_t n = c->len > RD_SEND_CHUNK ? RD_SEND_CHUNK : c->len;
            memcpy(sbuf, c->data, n);
            if (n == c->len) {
                pf->head = c->next;
                free(c->data);
                free(c);
            } else {
                memmove(c->data, c->data + n, c->len - n);
                c->off += n;
                c->len -= n;
            }
            pf->send_off += n;
            WakeAllConditionVariable(&pf->cv);
            LeaveCriticalSection(&pf->cs);
            if (!send_all(s, (const char *)sbuf, n)) err = -EIO;
            EnterCriticalSection(&pf->cs);
        } else if (pf->writer_closed) {
            /* A sparse tail or a gap that will never be filled: send zeros. */
            uint64_t limit = pf->head ? pf->head->off : pf->planned;
            if (limit > pf->planned) limit = pf->planned;
            if (limit <= pf->send_off || (pf->head && pf->head->off < pf->send_off)) {
                err = -EIO;
                break;
            }
            uint64_t n64 = limit - pf->send_off;
            size_t n = n64 > RD_SEND_CHUNK ? RD_SEND_CHUNK : (size_t)n64;
            memset(sbuf, 0, n);
            pf->send_off += n;
            WakeAllConditionVariable(&pf->cv);
            LeaveCriticalSection(&pf->cs);
            if (!send_all(s, (const char *)sbuf, n)) err = -EIO;
            EnterCriticalSection(&pf->cs);
        } else {
            SleepConditionVariableCS(&pf->cv, &pf->cs, INFINITE);
        }
    }
    if (pf->abort) err = -EIO;
    LeaveCriticalSection(&pf->cs);

    if (!err) {
        int code = read_http_status(s);
        EnterCriticalSection(&pf->cs);
        pf->http_status = code;
        if (code < 200 || code >= 300) err = -EIO;
        LeaveCriticalSection(&pf->cs);
    }

    EnterCriticalSection(&pf->cs);
    pf->sock = INVALID_SOCKET;
    pf->sender_err = err;
    if (err) pf->failed = 1;
    pf->sender_done = 1;
    WakeAllConditionVariable(&pf->cv);
    LeaveCriticalSection(&pf->cs);
    closesocket(s);
    free(sbuf);
    return 0;
}

/* Caller holds g_lock for pf state updates. Starts the live PUT for `size` bytes. */
static int stream_start_locked(PendingFile *pf, uint64_t size) {
    pf->planned = size;
    pf->size = size;
    pf->size_known = 1;
    pf->needs_commit = 1;
    pf->stream_mode = 1;
    SOCKET s = put_open(g_port, pf->path, size);
    if (s == INVALID_SOCKET) {
        pf->failed = 1;
        pf->sender_done = 1;
        pf->sender_err = -EIO;
        return 0;
    }
    pf->sock = s;
    pf->thread = CreateThread(NULL, 0, sender_thread, pf, 0, NULL);
    if (!pf->thread) {
        closesocket(s);
        pf->sock = INVALID_SOCKET;
        pf->failed = 1;
        pf->sender_done = 1;
        pf->sender_err = -EIO;
        return 0;
    }
    return 1;
}

static int stream_wait_done(PendingFile *pf) {
    EnterCriticalSection(&pf->cs);
    pf->writer_closed = 1;
    WakeAllConditionVariable(&pf->cv);
    while (!pf->sender_done) SleepConditionVariableCS(&pf->cv, &pf->cs, INFINITE);
    int err = pf->sender_err;
    LeaveCriticalSection(&pf->cs);
    return err ? -EIO : 0;
}

static int stream_write(PendingFile *pf, uint64_t off, const char *buf, size_t len, uint64_t planned) {
    EnterCriticalSection(&pf->cs);
    if (pf->failed) {
        LeaveCriticalSection(&pf->cs);
        return -EIO;
    }
    if (off < pf->send_off) {
        uint64_t skip = pf->send_off - off;
        if (skip >= len) {
            /* Entire write is in already-sent bytes (rare rewrite). Keep going. */
            LeaveCriticalSection(&pf->cs);
            return (int)len;
        }
        flogf("fuse: rewrite behind stream position for %s ignored prefix", pf->path);
        off += skip;
        buf += skip;
        len -= (size_t)skip;
    }
    if (off + len > planned) {
        if (off >= planned) {
            LeaveCriticalSection(&pf->cs);
            return -EIO;
        }
        len = (size_t)(planned - off);
        if (!len) {
            LeaveCriticalSection(&pf->cs);
            return (int)len;
        }
    }
    while (!pf->failed && !pf->writer_closed && !pf->abort && off > pf->send_off &&
           off + len > pf->send_off + RD_WINDOW) {
        SleepConditionVariableCS(&pf->cv, &pf->cs, INFINITE);
    }
    if (pf->failed || pf->abort) {
        LeaveCriticalSection(&pf->cs);
        return -EIO;
    }
    int ok = chunk_insert(pf, off, (const unsigned char *)buf, len);
    if (ok) {
        WakeAllConditionVariable(&pf->cv);
    } else {
        pf->failed = 1;
    }
    LeaveCriticalSection(&pf->cs);
    return ok ? (int)len : -EIO;
}

/* ---------- Spool fallback (files whose size is not known before writing) ---------- */
static int spool_create_locked(PendingFile *pf, uint64_t initial_size, const unsigned char *preload, size_t preload_len) {
    if (pf->spool_mode) return 1;
    wchar_t tmpdir[MAX_PATH + 1];
    DWORD n = GetTempPathW(MAX_PATH, tmpdir);
    (void)n;
    wchar_t path[MAX_PATH + 32];
    LONG seq = InterlockedIncrement(&g_spool_seq);
    _snwprintf(path, MAX_PATH + 30, L"%lsrd_fuse_%lu_%ld.tmp", tmpdir, (unsigned long)GetCurrentProcessId(), (long)seq);
    HANDLE h = CreateFileW(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_TEMPORARY | FILE_FLAG_DELETE_ON_CLOSE, NULL);
    if (h == INVALID_HANDLE_VALUE) return 0;
    pf->spool = h;
    pf->spool_mode = 1;
    pf->spool_size = 0;
    pf->spool_dirty = 0;
    if (preload && preload_len) {
        DWORD wr = 0;
        if (!WriteFile(h, preload, (DWORD)preload_len, &wr, NULL) || wr != preload_len) {
            CloseHandle(h);
            pf->spool = INVALID_HANDLE_VALUE;
            pf->spool_mode = 0;
            return 0;
        }
    }
    pf->spool_size = initial_size;
    return 1;
}

/* Create the spool for an existing remote file. Its bytes are fetched lazily:
   blocks that the caller never reads or partially overwrites are pulled from
   the server only when needed, so overwriting a file does not download it. */
static int spool_load_existing(PendingFile *pf, uint64_t existing_size) {
    if (!spool_create_locked(pf, 0, NULL, 0)) return 0;
    pf->existing_size = existing_size;
    pf->spool_size = existing_size;
    pf->spool_dirty = 0;
    pf->n_loaded_blocks = (existing_size + SPOOL_BLOCK - 1) / SPOOL_BLOCK;
    if (pf->n_loaded_blocks) {
        pf->loaded = (unsigned char *)calloc((size_t)pf->n_loaded_blocks, 1);
        if (!pf->loaded) return 0;
    }
    return 1;
}

/* Fill [off, off+len) of the spool from the remote file. Caller holds pf->cs. */
static int spool_fill_range_locked(PendingFile *pf, uint64_t off, size_t len) {
    unsigned char *buf = (unsigned char *)malloc(SPOOL_BLOCK);
    if (!buf) return 0;
    int ok = 1;
    uint64_t pos = off, end = off + len;
    while (pos < end) {
        size_t want = (size_t)(end - pos > SPOOL_BLOCK ? SPOOL_BLOCK : end - pos);
        size_t got = 0;
        int code = http_get_range(g_port, pf->path, pos, want, buf, &got);
        if (code != 206 && code != 200) {
            ok = 0;
            break;
        }
        if (got == 0) {
            ok = 0;
            break;
        }
        LARGE_INTEGER fp;
        fp.QuadPart = (LONGLONG)pos;
        DWORD wr = 0;
        if (!SetFilePointerEx(pf->spool, fp, NULL, FILE_BEGIN) ||
            !WriteFile(pf->spool, buf, (DWORD)got, &wr, NULL) || wr != got) {
            ok = 0;
            break;
        }
        pos += got;
    }
    free(buf);
    return ok;
}

/* Make sure every original block that overlaps [off, off+len) is present in
   the spool. Caller holds pf->cs. */
static int spool_ensure_locked(PendingFile *pf, uint64_t off, uint64_t len) {
    if (!pf->loaded || pf->existing_size == 0) return 1;
    uint64_t end = off + len;
    if (end > pf->existing_size) end = pf->existing_size;
    uint64_t pos = off;
    while (pos < end) {
        uint64_t bi = pos / SPOOL_BLOCK;
        uint64_t bs = bi * SPOOL_BLOCK;
        uint64_t be = bs + SPOOL_BLOCK;
        if (be > pf->existing_size) be = pf->existing_size;
        if (!pf->loaded[bi]) {
            if (!spool_fill_range_locked(pf, bs, (size_t)(be - bs))) return 0;
            pf->loaded[bi] = 1;
        }
        pos = be;
    }
    return 1;
}

static int spool_block_loaded(PendingFile *pf, uint64_t bi) {
    if (!pf->loaded) return 1;
    if (bi >= pf->n_loaded_blocks) return 1;
    return pf->loaded[bi] != 0;
}

static int spool_write(PendingFile *pf, uint64_t off, const char *buf, size_t len) {
    EnterCriticalSection(&pf->cs);
    if (pf->failed) {
        LeaveCriticalSection(&pf->cs);
        return -EIO;
    }
    if (!pf->spool_mode && !spool_create_locked(pf, 0, NULL, 0)) {
        pf->failed = 1;
        LeaveCriticalSection(&pf->cs);
        return -EIO;
    }
    int ok = 1;
    /* Keep untouched original bytes of any partially overwritten block. */
    if (pf->loaded && len) {
        uint64_t first = off / SPOOL_BLOCK;
        uint64_t last = (off + len - 1) / SPOOL_BLOCK;
        for (uint64_t bi = first; bi <= last && ok; bi++) {
            if (spool_block_loaded(pf, bi)) continue;
            uint64_t bs = bi * SPOOL_BLOCK;
            uint64_t orig_end = bs + SPOOL_BLOCK;
            if (orig_end > pf->existing_size) orig_end = pf->existing_size;
            uint64_t cov_s = off > bs ? off : bs;
            uint64_t cov_e = off + len;
            if (cov_e > bs + SPOOL_BLOCK) cov_e = bs + SPOOL_BLOCK;
            if (bs >= pf->existing_size) {
                pf->loaded[bi] = 1; /* beyond the old EOF: fresh zero space */
            } else if (cov_s <= bs && cov_e >= orig_end) {
                pf->loaded[bi] = 1; /* fully overwritten: old data not needed */
            } else {
                if (!spool_fill_range_locked(pf, bs, (size_t)(orig_end - bs))) {
                    ok = 0;
                    break;
                }
                pf->loaded[bi] = 1;
            }
        }
    }
    if (ok && len) {
        LARGE_INTEGER pos;
        pos.QuadPart = (LONGLONG)off;
        if (!SetFilePointerEx(pf->spool, pos, NULL, FILE_BEGIN)) ok = 0;
        size_t done = 0;
        while (ok && done < len) {
            DWORD wr = 0;
            DWORD part = (DWORD)((len - done) > 0x100000 ? 0x100000 : (len - done));
            if (!WriteFile(pf->spool, buf + done, part, &wr, NULL) || wr == 0) {
                ok = 0;
                break;
            }
            done += wr;
        }
    }
    if (ok) {
        if (pf->loaded && len) {
            uint64_t first = off / SPOOL_BLOCK;
            uint64_t last = (off + len - 1) / SPOOL_BLOCK;
            for (uint64_t bi = first; bi <= last; bi++) {
                if (bi < pf->n_loaded_blocks) pf->loaded[bi] = 1;
            }
        }
        if (off + len > pf->spool_size) pf->spool_size = off + len;
        pf->spool_dirty = 1;
        pf->committed = 0;
    } else {
        pf->failed = 1;
    }
    uint64_t nsz = pf->spool_size;
    LeaveCriticalSection(&pf->cs);
    if (ok) {
        ensure_locks();
        EnterCriticalSection(&g_lock);
        pf->size = nsz;
        pf->size_known = 1;
        pf->needs_commit = 1;
        LeaveCriticalSection(&g_lock);
    }
    return ok ? (int)len : -EIO;
}

static int spool_read(PendingFile *pf, uint64_t off, char *out, size_t len) {
    EnterCriticalSection(&pf->cs);
    if (!pf->spool_mode || off >= pf->spool_size) {
        LeaveCriticalSection(&pf->cs);
        return 0;
    }
    size_t want = pf->spool_size - off > len ? len : (size_t)(pf->spool_size - off);
    if (!spool_ensure_locked(pf, off, want)) {
        LeaveCriticalSection(&pf->cs);
        return -EIO;
    }
    LARGE_INTEGER pos;
    pos.QuadPart = (LONGLONG)off;
    int ok = SetFilePointerEx(pf->spool, pos, NULL, FILE_BEGIN) ? 1 : 0;
    DWORD rd = 0;
    if (ok) ok = ReadFile(pf->spool, out, (DWORD)want, &rd, NULL) ? 1 : 0;
    LeaveCriticalSection(&pf->cs);
    return ok ? (int)rd : -EIO;
}

/* PUT the spool contents with a known Content-Length; blocks until the server answers. */
static int put_from_spool(PendingFile *pf, uint64_t total) {
    EnterCriticalSection(&pf->cs);
    /* Pull any original blocks the writer never touched and make the physical
       length match what the server will receive. */
    uint64_t limit = total < pf->existing_size ? total : pf->existing_size;
    int ok = 1;
    if (pf->loaded && pf->existing_size > 0 && limit > 0) {
        uint64_t pos = 0;
        while (ok && pos < limit) {
            uint64_t bi = pos / SPOOL_BLOCK;
            uint64_t bs = bi * SPOOL_BLOCK;
            uint64_t be = bs + SPOOL_BLOCK;
            if (be > pf->existing_size) be = pf->existing_size;
            if (!pf->loaded[bi]) {
                if (!spool_fill_range_locked(pf, bs, (size_t)(be - bs))) {
                    ok = 0;
                    break;
                }
                pf->loaded[bi] = 1;
            }
            pos = be;
        }
    }
    if (ok) {
        LARGE_INTEGER tp;
        tp.QuadPart = (LONGLONG)total;
        if (!SetFilePointerEx(pf->spool, tp, NULL, FILE_BEGIN) || !SetEndOfFile(pf->spool)) ok = 0;
    }
    if (!ok) {
        LeaveCriticalSection(&pf->cs);
        return -EIO;
    }
    SOCKET s = put_open(g_port, pf->path, total);
    if (s == INVALID_SOCKET) {
        LeaveCriticalSection(&pf->cs);
        return -EIO;
    }
    LARGE_INTEGER zero;
    zero.QuadPart = 0;
    SetFilePointerEx(pf->spool, zero, NULL, FILE_BEGIN);
    unsigned char *buf = (unsigned char *)malloc(RD_SEND_CHUNK);
    if (!buf) {
        closesocket(s);
        LeaveCriticalSection(&pf->cs);
        return -EIO;
    }
    uint64_t left = total;
    while (ok && left > 0) {
        DWORD want = (DWORD)(left > RD_SEND_CHUNK ? RD_SEND_CHUNK : left);
        DWORD rd = 0;
        if (!ReadFile(pf->spool, buf, want, &rd, NULL) || rd == 0) {
            ok = 0;
            break;
        }
        if (!send_all(s, (const char *)buf, rd)) {
            ok = 0;
            break;
        }
        left -= rd;
    }
    free(buf);
    int code = ok ? read_http_status(s) : 0;
    closesocket(s);
    LeaveCriticalSection(&pf->cs);
    if (!ok) return -EIO;
    return (code >= 200 && code < 300) ? 0 : -EIO;
}

static uint64_t inode_of(const char *path) {
    uint64_t h = 1469598103934665603ULL;
    for (const unsigned char *p = (const unsigned char *)path; *p; p++) {
        unsigned char c = (unsigned char)tolower(*p);
        h ^= c;
        h *= 1099511628211ULL;
    }
    if (h == 0 || h == 1) h = 2;
    return h;
}

static void fill_stat_common(struct fuse_stat *st, const char *path, int is_dir, uint64_t size,
                             int64_t mtime_ms, int64_t ctime_ms) {
    memset(st, 0, sizeof(*st));
    st->st_ino = inode_of(path);
    st->st_mode = (is_dir ? (S_IFDIR | 0777) : (S_IFREG | 0666));
    st->st_nlink = is_dir ? 2 : 1;
    st->st_uid = 0;
    st->st_gid = 0;
    st->st_size = (fuse_off_t)size;
    st->st_blksize = 4096;
    st->st_blocks = (fuse_blkcnt_t)((size + 511) / 512);
    if (mtime_ms <= 0) mtime_ms = 1700000000000LL;
    if (ctime_ms <= 0) ctime_ms = mtime_ms;
    st->st_mtim.tv_sec = mtime_ms / 1000;
    st->st_mtim.tv_nsec = (mtime_ms % 1000) * 1000000LL;
    st->st_ctim.tv_sec = ctime_ms / 1000;
    st->st_ctim.tv_nsec = (ctime_ms % 1000) * 1000000LL;
    st->st_atim = st->st_mtim;
}

/* Caller must hold g_lock. */
static int stat_pending_locked(const char *path, struct fuse_stat *st) {
    PendingFile *pf = pending_find(path);
    if (!pf) return 0;
    FILETIME ft;
    GetSystemTimeAsFileTime(&ft);
    int64_t now = (((int64_t)ft.dwHighDateTime << 32) | ft.dwLowDateTime) / 10000 - 11644473600000LL;
    fill_stat_common(st, path, 0, pf->size, now, now);
    return 1;
}

static int rd_getattr(const char *path, struct fuse_stat *st) {
    ensure_locks();
    EnterCriticalSection(&g_lock);
    if (stat_pending_locked(path, st)) {
        LeaveCriticalSection(&g_lock);
        return 0;
    }
    LeaveCriticalSection(&g_lock);
    wd_fuse_stat_t ws;
    memset(&ws, 0, sizeof(ws));
    int rc = rd_fuse_stat(path, &ws);
    if (rc != 0 || !ws.exists) return -ENOENT;
    fill_stat_common(st, path, ws.is_dir, (uint64_t)(ws.size > 0 ? ws.size : 0), ws.mtime_ms, ws.ctime_ms);
    return 0;
}

static int rd_fgetattr(const char *path, struct fuse_stat *st, struct fuse_file_info *fi) {
    (void)fi;
    return rd_getattr(path, st);
}

static int rd_access(const char *path, int mask) {
    (void)mask;
    ensure_locks();
    EnterCriticalSection(&g_lock);
    PendingFile *pf = pending_find(path);
    LeaveCriticalSection(&g_lock);
    if (pf) return 0;
    wd_fuse_stat_t ws;
    memset(&ws, 0, sizeof(ws));
    if (rd_fuse_stat(path, &ws) == 0 && ws.exists) return 0;
    return -ENOENT;
}

typedef struct {
    char **items;
    int count;
    int cap;
    int failed;
} NameList;

static void nl_add(NameList *nl, const char *name) {
    if (!name || !*name || nl->failed) return;
    for (int i = 0; i < nl->count; i++) {
        if (path_eq_ci(nl->items[i], name)) return;
    }
    if (nl->count >= nl->cap) {
        int ncap = nl->cap ? nl->cap * 2 : 32;
        char **ni = (char **)realloc(nl->items, sizeof(char *) * (size_t)ncap);
        if (!ni) {
            nl->failed = 1;
            return;
        }
        nl->items = ni;
        nl->cap = ncap;
    }
    nl->items[nl->count] = _strdup(name);
    if (nl->items[nl->count]) nl->count++;
}

static void nl_rust_cb(const char *name, void *ctx) {
    nl_add((NameList *)ctx, name);
}

static int rd_opendir(const char *path, struct fuse_file_info *fi) {
    (void)fi;
    ensure_locks();
    EnterCriticalSection(&g_lock);
    PendingFile *pf = pending_find(path);
    LeaveCriticalSection(&g_lock);
    if (pf) return -ENOTDIR;
    wd_fuse_stat_t ws;
    memset(&ws, 0, sizeof(ws));
    if (rd_fuse_stat(path, &ws) != 0 || !ws.exists) return -ENOENT;
    if (!ws.is_dir) return -ENOTDIR;
    return 0;
}

static int rd_readdir(const char *path, void *buf, fuse_fill_dir_t filler, fuse_off_t off,
                      struct fuse_file_info *fi) {
    (void)off;
    (void)fi;
    NameList nl;
    memset(&nl, 0, sizeof(nl));
    if (rd_fuse_list(path, nl_rust_cb, &nl) != 0) {
        for (int i = 0; i < nl.count; i++) free(nl.items[i]);
        free(nl.items);
        return -ENOENT;
    }
    ensure_locks();
    EnterCriticalSection(&g_lock);
    for (PendingFile *pf = g_pending; pf; pf = pf->next) {
        char parent[1024];
        const char *slash = strrchr(pf->path, '/');
        if (!slash) continue;
        size_t plen = (slash == pf->path) ? 1 : (size_t)(slash - pf->path);
        if (plen >= sizeof(parent)) continue;
        memcpy(parent, pf->path, plen);
        parent[plen] = 0;
        if (path_eq_ci(parent, path)) nl_add(&nl, slash + 1);
    }
    LeaveCriticalSection(&g_lock);
    filler(buf, ".", NULL, 0);
    filler(buf, "..", NULL, 0);
    for (int i = 0; i < nl.count; i++) {
        filler(buf, nl.items[i], NULL, 0);
        free(nl.items[i]);
    }
    free(nl.items);
    return 0;
}

static int rd_releasedir(const char *path, struct fuse_file_info *fi) {
    (void)path;
    (void)fi;
    return 0;
}

static int rd_statfs(const char *path, struct fuse_statvfs *st) {
    (void)path;
    memset(st, 0, sizeof(*st));
    st->f_bsize = 4096;
    st->f_frsize = 4096;
    st->f_blocks = 1ULL << 38; /* 1 PB of 4K blocks */
    st->f_bfree = 1ULL << 38;
    st->f_bavail = 1ULL << 38;
    st->f_files = 1ULL << 32;
    st->f_ffree = 1ULL << 32;
    st->f_favail = 1ULL << 32;
    st->f_namemax = 255;
    return 0;
}

static int rd_chmod(const char *path, fuse_mode_t mode) { (void)path; (void)mode; return 0; }
static int rd_chown(const char *path, fuse_uid_t uid, fuse_gid_t gid) { (void)path; (void)uid; (void)gid; return 0; }
static int rd_utimens(const char *path, const struct fuse_timespec tv[2]) { (void)path; (void)tv; return 0; }
static int rd_setcrtime(const char *path, const struct fuse_timespec *tv) { (void)path; (void)tv; return 0; }
static int rd_setchgtime(const char *path, const struct fuse_timespec *tv) { (void)path; (void)tv; return 0; }
static int rd_setbkuptime(const char *path, const struct fuse_timespec *tv) { (void)path; (void)tv; return 0; }
static int rd_chflags(const char *path, uint32_t flags) { (void)path; (void)flags; return 0; }
static void *rd_init(struct fuse_conn_info *conn) { (void)conn; return NULL; }

static int status_to_errno(int code) {
    if (code >= 200 && code < 300) return 0;
    switch (code) {
        case 404: return -ENOENT;
        case 403: return -EACCES;
        case 405: return -EEXIST;
        case 409: return -ENOENT;
        case 400: return -EINVAL;
        default: return -EIO;
    }
}

static int rd_mkdir(const char *path, fuse_mode_t mode) {
    (void)mode;
    ensure_locks();
    int code = http_simple(g_port, "MKCOL", path, NULL, NULL, 0);
    if (code == 405) return -EEXIST;
    if (code == 409) return -ENOENT;
    return status_to_errno(code);
}

static int rd_unlink(const char *path) {
    ensure_locks();
    int code = http_simple(g_port, "DELETE", path, NULL, NULL, 0);
    return status_to_errno(code);
}

static int rd_rmdir(const char *path) {
    ensure_locks();
    int code = http_simple(g_port, "DELETE", path, NULL, NULL, 0);
    if (code == 404) return -ENOENT;
    if (code == 409 || code == 405) return -ENOTEMPTY;
    return status_to_errno(code);
}

static int rd_rename(const char *oldpath, const char *newpath) {
    ensure_locks();
    char *enc = url_enc(newpath);
    if (!enc) return -EIO;
    size_t need = strlen(enc) + 128;
    char *extra = (char *)malloc(need);
    if (!extra) {
        free(enc);
        return -EIO;
    }
    _snprintf(extra, need - 1,
        "Destination: http://127.0.0.1:%d/%s\r\nOverwrite: T\r\n", g_port, enc);
    free(enc);
    int code = http_simple(g_port, "MOVE", oldpath, extra, NULL, 0);
    free(extra);
    if (code == 404) return -ENOENT;
    if (code == 405 || code == 409) return -EEXIST;
    return status_to_errno(code);
}

/* ---------- File handles / writes ---------- */
static PendingFile *pending_alloc(const char *path) {
    PendingFile *pf = (PendingFile *)calloc(1, sizeof(*pf));
    if (!pf) return NULL;
    pf->path = _strdup(path);
    if (!pf->path) {
        free(pf);
        return NULL;
    }
    InitializeCriticalSection(&pf->cs);
    InitializeConditionVariable(&pf->cv);
    pf->sock = INVALID_SOCKET;
    pf->spool = INVALID_HANDLE_VALUE;
    pf->thread = NULL;
    pf->size = 0;
    pf->planned = 0;
    pf->size_known = 0;
    pf->needs_commit = 1;
    pf->spool_mode = 0;
    pf->stream_mode = 0;
    pf->sender_done = 0;
    pf->sender_err = 0;
    pf->failed = 0;
    return pf;
}

static void pending_destroy(PendingFile *pf) {
    if (pf->thread) {
        WaitForSingleObject(pf->thread, INFINITE);
        CloseHandle(pf->thread);
        pf->thread = NULL;
    }
    chunks_clear(pf);
    free(pf->loaded);
    pf->loaded = NULL;
    if (pf->spool != INVALID_HANDLE_VALUE && pf->spool != NULL) CloseHandle(pf->spool);
    DeleteCriticalSection(&pf->cs);
    free(pf->path);
    free(pf);
}

static PendingFile *pending_chain_add(PendingFile *pf) {
    EnterCriticalSection(&g_lock);
    pf->next = g_pending;
    g_pending = pf;
    LeaveCriticalSection(&g_lock);
    return pf;
}

static FuseFile *file_add_locked(const char *path, int writable, int append, PendingFile *pf) {
    FuseFile *f = (FuseFile *)calloc(1, sizeof(*f));
    if (!f) return NULL;
    f->path = _strdup(path);
    if (!f->path) {
        free(f);
        return NULL;
    }
    f->fh = g_next_fh++;
    f->writable = writable;
    f->append = append;
    f->pf = pf;
    InitializeCriticalSection(&f->io_cs);
    f->next = g_files;
    g_files = f;
    return f;
}

static int rd_create(const char *path, fuse_mode_t mode, struct fuse_file_info *fi) {
    (void)mode;
    ensure_locks();
    char parent[1024];
    const char *slash = strrchr(path, '/');
    if (!slash) return -EINVAL;
    size_t plen = (slash == path) ? 1 : (size_t)(slash - path);
    if (plen >= sizeof(parent)) return -EINVAL;
    memcpy(parent, path, plen);
    parent[plen] = 0;
    EnterCriticalSection(&g_lock);
    int parent_pending = pending_find(parent) != NULL;
    LeaveCriticalSection(&g_lock);
    if (!parent_pending) {
        wd_fuse_stat_t ws;
        memset(&ws, 0, sizeof(ws));
        if (rd_fuse_stat(parent, &ws) != 0 || !ws.exists) return -ENOENT;
        if (!ws.is_dir) return -ENOTDIR;
    }
    int append = (fi->flags & 8) != 0;
    PendingFile *pf = pending_alloc(path);
    if (!pf) return -ENOMEM;
    pending_chain_add(pf);
    EnterCriticalSection(&g_lock);
    FuseFile *f = file_add_locked(path, 1, append, pf);
    LeaveCriticalSection(&g_lock);
    DBG("create %s fh=%llu", path, (unsigned long long)(f ? f->fh : 0));
    if (!f) {
        /* Remove pending again. */
        EnterCriticalSection(&g_lock);
        PendingFile **pp = &g_pending;
        while (*pp) {
            if (*pp == pf) {
                *pp = pf->next;
                break;
            }
            pp = &(*pp)->next;
        }
        LeaveCriticalSection(&g_lock);
        pending_destroy(pf);
        return -ENOMEM;
    }
    fi->fh = f->fh;
    return 0;
}

static int rd_open(const char *path, struct fuse_file_info *fi) {
    ensure_locks();
    int acc = fi->flags & 3;
    DBG("open %s flags=0x%x acc=%d", path, fi->flags, acc);
    int writable = (acc == 1 || acc == 2);
    int append = (fi->flags & 8) != 0;
    int trunc = (fi->flags & 0x200) != 0;

    if (!writable) {
        EnterCriticalSection(&g_lock);
        int is_pending = pending_find(path) != NULL;
        LeaveCriticalSection(&g_lock);
        wd_fuse_stat_t ws;
        memset(&ws, 0, sizeof(ws));
        if (!is_pending) {
            if (rd_fuse_stat(path, &ws) != 0 || !ws.exists) return -ENOENT;
            if (ws.is_dir) return -EISDIR;
        }
        EnterCriticalSection(&g_lock);
        FuseFile *f = file_add_locked(path, 0, 0, NULL);
        LeaveCriticalSection(&g_lock);
        if (!f) return -ENOMEM;
        f->fsize = (uint64_t)(ws.size > 0 ? ws.size : 0);
        fi->fh = f->fh;
        return 0;
    }

    /* Writing an existing file without O_TRUNC: keep its bytes in a spool file. */
    EnterCriticalSection(&g_lock);
    PendingFile *existing = pending_find(path);
    LeaveCriticalSection(&g_lock);
    if (existing) return -EACCES;

    wd_fuse_stat_t ws;
    memset(&ws, 0, sizeof(ws));
    int found = (rd_fuse_stat(path, &ws) == 0 && ws.exists);
    if (found && ws.is_dir) return -EISDIR;
    int trunc_flag = trunc;
    if (found && (fi->flags & 0x400) != 0) return -EEXIST;
    if (!found && !(fi->flags & 0x100)) {
        /* open(O_WRONLY) without create on a missing file */
        return -ENOENT;
    }
    if (trunc_flag) {
        /* Like create: discard the old content, commit a fresh file. */
        PendingFile *pf = pending_alloc(path);
        if (!pf) return -ENOMEM;
        pending_chain_add(pf);
        EnterCriticalSection(&g_lock);
        FuseFile *f = file_add_locked(path, 1, append, pf);
        LeaveCriticalSection(&g_lock);
        if (!f) return -ENOMEM;
        fi->fh = f->fh;
        return 0;
    }
    if (!found) {
        PendingFile *pf = pending_alloc(path);
        if (!pf) return -ENOMEM;
        pending_chain_add(pf);
        EnterCriticalSection(&g_lock);
        FuseFile *f = file_add_locked(path, 1, append, pf);
        LeaveCriticalSection(&g_lock);
        if (!f) return -ENOMEM;
        fi->fh = f->fh;
        return 0;
    }
    /* Existing file opened for update: copy into a spool file. */
    PendingFile *pf = pending_alloc(path);
    if (!pf) return -ENOMEM;
    pf->size = (uint64_t)(ws.size > 0 ? ws.size : 0);
    pf->size_known = 1;
    pf->needs_commit = 0;
    if (!spool_load_existing(pf, pf->size)) {
        pending_destroy(pf);
        return -EIO;
    }
    pending_chain_add(pf);
    EnterCriticalSection(&g_lock);
    FuseFile *f = file_add_locked(path, 1, append, pf);
    LeaveCriticalSection(&g_lock);
    if (!f) return -ENOMEM;
    fi->fh = f->fh;
    return 0;
}

static int do_ftruncate(PendingFile *pf, uint64_t size) {
    ensure_locks();
    DBG("ftruncate %s size=%llu stream=%d spool=%d existing=%llu", pf->path,
        (unsigned long long)size, pf->stream_mode, pf->spool_mode,
        (unsigned long long)pf->existing_size);
    if (pf->stream_mode) {
        int need_restart = 0;
        EnterCriticalSection(&pf->cs);
        uint64_t sent = pf->send_off;
        if (size == pf->planned) {
            LeaveCriticalSection(&pf->cs);
            return 0;
        }
        if (sent == 0 && !pf->sender_done) {
            need_restart = 1;
            pf->abort = 1;
            if (pf->sock != INVALID_SOCKET) shutdown(pf->sock, SD_BOTH);
            WakeAllConditionVariable(&pf->cv);
        }
        LeaveCriticalSection(&pf->cs);
        if (!need_restart) {
            flogf("fuse: cannot resize active upload %s", pf->path);
            return -EIO;
        }
        EnterCriticalSection(&pf->cs);
        while (!pf->sender_done) SleepConditionVariableCS(&pf->cv, &pf->cs, INFINITE);
        LeaveCriticalSection(&pf->cs);
        if (pf->thread) {
            WaitForSingleObject(pf->thread, INFINITE);
            CloseHandle(pf->thread);
            pf->thread = NULL;
        }
        EnterCriticalSection(&pf->cs);
        pf->abort = 0;
        pf->writer_closed = 0;
        pf->sender_done = 0;
        pf->sender_err = 0;
        pf->http_status = 0;
        pf->failed = 0;
        pf->stream_mode = 0;
        pf->abort = 0;
        chunks_clear(pf);
        LeaveCriticalSection(&pf->cs);
    }

    EnterCriticalSection(&pf->cs);
    int spool = pf->spool_mode;
    LeaveCriticalSection(&pf->cs);
    if (spool) {
        if (size == 0) {
            EnterCriticalSection(&pf->cs);
            LARGE_INTEGER pos;
            pos.QuadPart = 0;
            int ok = SetFilePointerEx(pf->spool, pos, NULL, FILE_BEGIN) && SetEndOfFile(pf->spool);
            if (ok) {
                pf->spool_size = 0;
                pf->existing_size = 0;
                pf->spool_was_truncated = 1;
                pf->spool_dirty = 1;
                pf->committed = 0;
            } else {
                pf->failed = 1;
            }
            LeaveCriticalSection(&pf->cs);
            if (!ok) return -EIO;
            EnterCriticalSection(&g_lock);
            pf->size = 0;
            pf->planned = 0;
            pf->size_known = 1;
            pf->needs_commit = 1;
            LeaveCriticalSection(&g_lock);
            return 0;
        }
        if (pf->spool_was_truncated && pf->spool_size == 0) {
            /* Truncated to zero, then sized before any write (Explorer/CopyFileEx
               overwrite flow): switch to a live streaming PUT of the known size. */
            EnterCriticalSection(&pf->cs);
            if (pf->spool != INVALID_HANDLE_VALUE && pf->spool != NULL) {
                CloseHandle(pf->spool);
                pf->spool = INVALID_HANDLE_VALUE;
            }
            pf->spool_mode = 0;
            pf->spool_dirty = 0;
            pf->spool_size = 0;
            pf->existing_size = 0;
            free(pf->loaded);
            pf->loaded = NULL;
            pf->n_loaded_blocks = 0;
            LeaveCriticalSection(&pf->cs);
            EnterCriticalSection(&g_lock);
            int ok_start = stream_start_locked(pf, size);
            LeaveCriticalSection(&g_lock);
            return ok_start ? 0 : -EIO;
        }
        EnterCriticalSection(&pf->cs);
        LARGE_INTEGER pos;
        pos.QuadPart = (LONGLONG)size;
        int ok = SetFilePointerEx(pf->spool, pos, NULL, FILE_BEGIN) && SetEndOfFile(pf->spool);
        if (ok) {
            pf->spool_size = size;
            pf->spool_dirty = 1;
            if (size < pf->existing_size) pf->existing_size = size;
            pf->committed = 0;
        } else {
            pf->failed = 1;
        }
        LeaveCriticalSection(&pf->cs);
        if (!ok) return -EIO;
        EnterCriticalSection(&g_lock);
        pf->size = size;
        pf->planned = size;
        pf->size_known = 1;
        pf->needs_commit = 1;
        LeaveCriticalSection(&g_lock);
        return 0;
    }

    EnterCriticalSection(&g_lock);
    if (size > 0) {
        if (!stream_start_locked(pf, size)) {
            LeaveCriticalSection(&g_lock);
            return -EIO;
        }
    } else {
        pf->planned = 0;
        pf->size = 0;
        pf->size_known = 1;
        pf->needs_commit = 1;
    }
    LeaveCriticalSection(&g_lock);
    return 0;
}

static int rd_truncate(const char *path, fuse_off_t size);

static int rd_ftruncate(const char *path, fuse_off_t size, struct fuse_file_info *fi) {
    (void)path;
    ensure_locks();
    PendingFile *pf = NULL;
    EnterCriticalSection(&g_lock);
    if (fi) {
        FuseFile *f = fh_find(fi->fh);
        if (f) pf = f->pf;
    }
    if (!pf) pf = pending_find(path);
    LeaveCriticalSection(&g_lock);
    if (pf) return do_ftruncate(pf, (uint64_t)size);
    return rd_truncate(path, size);
}

static int rd_truncate(const char *path, fuse_off_t size) {
    ensure_locks();
    EnterCriticalSection(&g_lock);
    PendingFile *pf = pending_find(path);
    LeaveCriticalSection(&g_lock);
    if (pf) return do_ftruncate(pf, (uint64_t)size);
    if (size == 0) {
        int code = http_simple(g_port, "PUT", path, NULL, NULL, 0);
        return status_to_errno(code);
    }
    return -ENOSYS;
}

static int rd_write(const char *path, const char *buf, size_t size, fuse_off_t off,
                    struct fuse_file_info *fi) {
    ensure_locks();
    if (size == 0) return 0;
    PendingFile *pf = NULL;
    int append = 0;
    EnterCriticalSection(&g_lock);
    FuseFile *f = fi ? fh_find(fi->fh) : NULL;
    if (f && f->writable && f->pf) {
        pf = f->pf;
        append = f->append;
        if (append) off = (fuse_off_t)pf->size;
        LeaveCriticalSection(&g_lock);
    } else {
        pf = pending_find(path);
        LeaveCriticalSection(&g_lock);
        if (!pf) return -EIO;
    }
    int stream = pf->stream_mode;
    DBG("write %s fh=%llu off=%lld size=%zu stream=%d spool=%d", path,
        (unsigned long long)(fi ? fi->fh : 0), (long long)off, size, stream, pf->spool_mode);
    if (stream) {
        uint64_t planned = pf->planned;
        return stream_write(pf, (uint64_t)off, buf, size, planned);
    }
    return spool_write(pf, (uint64_t)off, buf, size);
}

static int rd_read(const char *path, char *buf, size_t size, fuse_off_t off,
                   struct fuse_file_info *fi) {
    ensure_locks();
    if (size == 0) return 0;
    FuseFile *f = NULL;
    EnterCriticalSection(&g_lock);
    if (fi) f = fh_find(fi->fh);
    FuseFile *ff = f;
    PendingFile *pf = (ff && ff->writable) ? ff->pf : NULL;
    LeaveCriticalSection(&g_lock);

    if (pf) {
        if (pf->spool_mode) {
            return spool_read(pf, (uint64_t)off, buf, size);
        }
        if (pf->stream_mode) {
            EnterCriticalSection(&pf->cs);
            while (!pf->sender_done) SleepConditionVariableCS(&pf->cv, &pf->cs, INFINITE);
            int err = pf->sender_err;
            LeaveCriticalSection(&pf->cs);
            if (err) return -EIO;
        }
    } else {
        /* A read-only handle on a file that is still being uploaded: wait for it to commit. */
        for (;;) {
            EnterCriticalSection(&g_lock);
            PendingFile *p2 = pending_find(path);
            int spool = p2 && p2->spool_mode;
            int done = p2 && p2->stream_mode && p2->sender_done;
            LeaveCriticalSection(&g_lock);
            if (!p2) break;
            if (spool || done) break;
            DBG("read %s waiting for pending upload", path);
            Sleep(15);
        }
    }

    /* Read-only handle: cache a large read-ahead window so sequential readers
       (hashing, media players, Explorer preview) do not issue one HTTP GET per
       few KB. The server streams Range requests from Telegram on demand. */
    if (f && !f->writable && size <= RD_READAHEAD) {
        uint64_t off64 = (uint64_t)off;
        int res = -EIO;
        EnterCriticalSection(&f->io_cs);
        if (f->rcache_valid && off64 >= f->rcache_off &&
            off64 + size <= f->rcache_off + f->rcache_len) {
            memcpy(buf, f->rcache + (off64 - f->rcache_off), size);
            res = (int)size;
        } else {
            if (!f->rcache) f->rcache = (unsigned char *)malloc(RD_READAHEAD);
            if (!f->rcache) {
                LeaveCriticalSection(&f->io_cs);
                return -ENOMEM;
            }
            size_t want = RD_READAHEAD;
            if (f->fsize > 0) {
                if (off64 >= f->fsize) {
                    LeaveCriticalSection(&f->io_cs);
                    return 0;
                }
                uint64_t rem = f->fsize - off64;
                if (rem < want) want = (size_t)rem;
            }
            if (want < size) want = size;
            if (want > RD_READAHEAD) want = RD_READAHEAD;
            size_t got = 0;
            int code = http_get_range(g_port, path, off64, want, f->rcache, &got);
            DBG("read %s cache-fill off=%lld size=%zu want=%zu code=%d got=%zu", path,
                (long long)off, size, want, code, got);
            if (code == 206 || code == 200) {
                if (code == 200 && off64 > 0) {
                    LeaveCriticalSection(&f->io_cs);
                    return -EIO;
                }
                f->rcache_off = off64;
                f->rcache_len = got;
                f->rcache_valid = 1;
                size_t n = got < size ? got : size;
                if (n) memcpy(buf, f->rcache, n);
                res = (int)n;
            } else if (code == 416) {
                res = 0;
            } else if (code == 404) {
                res = -ENOENT;
            } else if (code == 403) {
                res = -EACCES;
            }
        }
        LeaveCriticalSection(&f->io_cs);
        return res;
    }

    size_t got = 0;
    DBG("read %s GET off=%lld size=%zu", path, (long long)off, size);
    int code = http_get_range(g_port, path, (uint64_t)off, size, (unsigned char *)buf, &got);
    DBG("read %s GET code=%d got=%zu", path, code, got);
    if (code == 206 || code == 200) {
        if (code == 200 && off > 0) return -EIO;
        return (int)got;
    }
    if (code == 404) return -ENOENT;
    if (code == 403) return -EACCES;
    if (code == 416) return 0;
    return -EIO;
}

/* Upload the pending file once (waits for Telegram). Safe to call twice: the
   close-time flush commits, and release then sees the stored result. */
static int pf_commit(PendingFile *pf) {
    EnterCriticalSection(&pf->cs);
    if (pf->committed) {
        int res = pf->commit_result;
        LeaveCriticalSection(&pf->cs);
        return res;
    }
    int stream = pf->stream_mode;
    int failed = pf->failed;
    int spool = pf->spool_mode;
    int needs = pf->needs_commit;
    int dirty = pf->spool_dirty;
    uint64_t len = pf->spool_size;
    LeaveCriticalSection(&pf->cs);
    int r = 0;
    if (stream) {
        r = stream_wait_done(pf);
    } else if (failed) {
        r = -EIO;
    } else if (spool) {
        if (needs || dirty) {
            r = put_from_spool(pf, len);
        }
    } else if (needs) {
        int code = http_simple(g_port, "PUT", pf->path, NULL, NULL, 0);
        r = (code >= 200 && code < 300) ? 0 : -EIO;
    }
    if (r) flogf("fuse: upload failed for %s", pf->path);
    EnterCriticalSection(&pf->cs);
    pf->committed = 1;
    pf->commit_result = r;
    LeaveCriticalSection(&pf->cs);
    return r;
}

static int rd_flush(const char *path, struct fuse_file_info *fi) {
    ensure_locks();
    DBG("flush %s fh=%llu", path, (unsigned long long)(fi ? fi->fh : 0));
    PendingFile *pf = NULL;
    EnterCriticalSection(&g_lock);
    FuseFile *f = fi ? fh_find(fi->fh) : NULL;
    if (f && f->writable && f->pf) pf = f->pf;
    LeaveCriticalSection(&g_lock);
    if (pf) return pf_commit(pf);
    return 0;
}

static int rd_fsync(const char *path, int datasync, struct fuse_file_info *fi) {
    (void)path;
    (void)datasync;
    (void)fi;
    return 0;
}

static int pf_release(PendingFile *pf) {
    DBG("pf_release %s stream=%d spool=%d size=%llu", pf->path, pf->stream_mode, pf->spool_mode,
        (unsigned long long)pf->size);
    int r = pf_commit(pf);
    EnterCriticalSection(&g_lock);
    PendingFile **pp = &g_pending;
    while (*pp) {
        if (*pp == pf) {
            *pp = pf->next;
            break;
        }
        pp = &(*pp)->next;
    }
    LeaveCriticalSection(&g_lock);
    pending_destroy(pf);
    return r;
}

static int rd_release(const char *path, struct fuse_file_info *fi) {
    DBG("release %s fh=%llu", path, (unsigned long long)(fi ? fi->fh : 0));
    ensure_locks();
    EnterCriticalSection(&g_lock);
    FuseFile **pp = &g_files;
    FuseFile *f = NULL;
    while (*pp) {
        if ((*pp)->fh == fi->fh) {
            f = *pp;
            *pp = f->next;
            break;
        }
        pp = &(*pp)->next;
    }
    LeaveCriticalSection(&g_lock);
    int r = 0;
    if (f) {
        if (f && f->writable && f->pf) r = pf_release(f->pf);
        DeleteCriticalSection(&f->io_cs);
        free(f->rcache);
        free(f->path);
        free(f);
    }
    return r;
}

/* ---------- WinFsp mount / unmount ---------- */
static struct fuse_operations rd_ops = {
    .getattr = rd_getattr,
    .mkdir = rd_mkdir,
    .unlink = rd_unlink,
    .rmdir = rd_rmdir,
    .rename = rd_rename,
    .truncate = rd_truncate,
    .open = rd_open,
    .read = rd_read,
    .write = rd_write,
    .statfs = rd_statfs,
    .flush = rd_flush,
    .release = rd_release,
    .fsync = rd_fsync,
    .opendir = rd_opendir,
    .readdir = rd_readdir,
    .releasedir = rd_releasedir,
    .init = rd_init,
    .access = rd_access,
    .create = rd_create,
    .ftruncate = rd_ftruncate,
    .fgetattr = rd_fgetattr,
    .utimens = rd_utimens,
    .chmod = rd_chmod,
    .chown = rd_chown,
    .setbkuptime = rd_setbkuptime,
    .setchgtime = rd_setchgtime,
    .setcrtime = rd_setcrtime,
    .chflags = rd_chflags,
};

static int load_winfsp(void) {
    if (p_fuse_mount && p_fuse_new && p_fuse_loop_mt && p_fuse_exit && p_fuse_unmount && p_fuse_destroy)
        return 1;
    const wchar_t *cands[6];
    int n = 0;
    wchar_t p1[MAX_PATH], p2[MAX_PATH], p3[MAX_PATH];
    if (GetEnvironmentVariableW(L"ProgramFiles(x86)", p1, MAX_PATH) > 0) {
        _snwprintf(p2, MAX_PATH, L"%ls\\WinFsp\\bin\\winfsp-x64.dll", p1);
        cands[n++] = p2;
    }
    wchar_t pf[MAX_PATH];
    if (GetEnvironmentVariableW(L"ProgramFiles", pf, MAX_PATH) > 0) {
        _snwprintf(p3, MAX_PATH, L"%ls\\WinFsp\\bin\\winfsp-x64.dll", pf);
        cands[n++] = p3;
    }
    cands[n++] = L"C:\\Program Files (x86)\\WinFsp\\bin\\winfsp-x64.dll";
    cands[n++] = L"C:\\Program Files\\WinFsp\\bin\\winfsp-x64.dll";
    HMODULE h = NULL;
    for (int i = 0; i < n && !h; i++) h = LoadLibraryW(cands[i]);
    if (!h) return 0;
    p_fuse_mount = (fn_fuse_mount)(void *)GetProcAddress(h, "fuse_mount");
    p_fuse_new = (fn_fuse_new)(void *)GetProcAddress(h, "fuse_new");
    p_fuse_loop_mt = (fn_fuse_loop_mt)(void *)GetProcAddress(h, "fuse_loop_mt");
    p_fuse_exit = (fn_fuse_exit)(void *)GetProcAddress(h, "fuse_exit");
    p_fuse_unmount = (fn_fuse_unmount)(void *)GetProcAddress(h, "fuse_unmount");
    p_fuse_destroy = (fn_fuse_destroy)(void *)GetProcAddress(h, "fuse_destroy");
    if (!p_fuse_mount || !p_fuse_new || !p_fuse_loop_mt || !p_fuse_exit || !p_fuse_unmount || !p_fuse_destroy) {
        FreeLibrary(h);
        p_fuse_mount = NULL;
        p_fuse_new = NULL;
        p_fuse_loop_mt = NULL;
        p_fuse_exit = NULL;
        p_fuse_unmount = NULL;
        p_fuse_destroy = NULL;
        return 0;
    }
    g_winfsp = h;
    return 1;
}

static char g_arg0[] = "RustDrive";
static char g_arg1[] = "-o";
static char g_arg2[] = "uid=-1,gid=-1,volname=RustDrive,FlushOnCleanup=1";
static char *g_argv[5];
static struct fuse_args g_args;

static DWORD WINAPI mount_thread(LPVOID arg) {
    (void)arg;
    g_ch = p_fuse_mount(g_letter, &g_args);
    if (!g_ch) {
        DWORD e = GetLastError();
        g_mount_err = 1;
        _snprintf(g_mount_errmsg, sizeof(g_mount_errmsg) - 1, "WinFsp could not mount %s (error %lu)", g_letter, (unsigned long)e);
        InterlockedExchange(&g_ready, 1);
        SetEvent(g_ready_evt);
        return 0;
    }
    g_f = p_fuse_new(g_ch, &g_args, &rd_ops, sizeof(rd_ops), NULL);
    if (!g_f) {
        DWORD e = GetLastError();
        g_mount_err = 1;
        _snprintf(g_mount_errmsg, sizeof(g_mount_errmsg) - 1, "WinFsp could not create the file system (error %lu)", (unsigned long)e);
        p_fuse_unmount(g_letter, g_ch);
        g_ch = NULL;
        InterlockedExchange(&g_ready, 1);
        SetEvent(g_ready_evt);
        return 0;
    }
    InterlockedExchange(&g_ready, 1);
    SetEvent(g_ready_evt);
    p_fuse_loop_mt(g_f);
    InterlockedExchange(&g_done, 1);
    SetEvent(g_done_evt);
    return 0;
}

int wd_fuse_available(void) {
    return load_winfsp();
}

int wd_fuse_mount(const wchar_t *letter, int port, const char *token, char *errbuf, int errcap) {
    ensure_locks();
    if (errbuf && errcap > 0) errbuf[0] = 0;
    if (!token || !token[0]) {
        if (errbuf) _snprintf(errbuf, (size_t)errcap - 1, "Missing local server token");
        return -1;
    }
    _snprintf(g_token, sizeof(g_token) - 1, "%s", token);
    if (g_mounted) {
        if (errbuf) _snprintf(errbuf, (size_t)errcap - 1, "A direct drive is already mounted");
        return -1;
    }
    if (!load_winfsp()) {
        if (errbuf) _snprintf(errbuf, (size_t)errcap - 1, "WinFsp is not installed");
        return -1;
    }
    char ansi[32];
    if (WideCharToMultiByte(CP_UTF8, 0, letter, -1, ansi, sizeof(ansi), NULL, NULL) <= 0) {
        if (errbuf) _snprintf(errbuf, (size_t)errcap - 1, "Invalid drive letter");
        return -1;
    }
    _snprintf(g_letter, sizeof(g_letter) - 1, "%s", ansi);
    g_port = port;
    g_ready_evt = CreateEventW(NULL, TRUE, FALSE, NULL);
    g_done_evt = CreateEventW(NULL, TRUE, FALSE, NULL);
    InterlockedExchange(&g_ready, 0);
    InterlockedExchange(&g_done, 0);
    g_mount_err = 0;
    g_mount_errmsg[0] = 0;
    g_argv[0] = g_arg0;
    g_argv[1] = g_arg1;
    g_argv[2] = g_arg2;
    g_argv[3] = g_letter;
    g_argv[4] = NULL;
    g_args.argc = 4;
    g_args.argv = g_argv;
    g_args.allocated = 0;
    g_mount_thread = CreateThread(NULL, 0, mount_thread, NULL, 0, NULL);
    if (!g_mount_thread) {
        if (errbuf) _snprintf(errbuf, (size_t)errcap - 1, "Could not start the WinFsp mount thread");
        return -1;
    }
    DWORD w = WaitForSingleObject(g_ready_evt, 20000);
    if (w != WAIT_OBJECT_0) {
        if (errbuf) _snprintf(errbuf, (size_t)errcap - 1, "Timed out waiting for WinFsp to mount %s", g_letter);
        return -1;
    }
    if (g_mount_err) {
        if (errbuf) _snprintf(errbuf, (size_t)errcap - 1, "%s", g_mount_errmsg);
        WaitForSingleObject(g_mount_thread, 3000);
        CloseHandle(g_mount_thread);
        g_mount_thread = NULL;
        CloseHandle(g_ready_evt);
        CloseHandle(g_done_evt);
        g_ready_evt = g_done_evt = NULL;
        return -1;
    }
    g_mounted = 1;
    return 0;
}

int wd_fuse_unmount(void) {
    ensure_locks();
    if (!g_mounted && !g_mount_thread) return 0;
    /* Abort any upload in flight so callbacks waiting on Telegram wake up. */
    EnterCriticalSection(&g_lock);
    for (PendingFile *pf = g_pending; pf; pf = pf->next) {
        EnterCriticalSection(&pf->cs);
        if (pf->stream_mode && !pf->sender_done) stream_abort_locked(pf);
        LeaveCriticalSection(&pf->cs);
    }
    LeaveCriticalSection(&g_lock);
    if (g_f && p_fuse_exit) p_fuse_exit(g_f);
    if (g_done_evt) WaitForSingleObject(g_done_evt, 8000);
    if (g_ch && p_fuse_unmount) p_fuse_unmount(g_letter, g_ch);
    g_ch = NULL;
    if (g_f && p_fuse_destroy) p_fuse_destroy(g_f);
    g_f = NULL;
    if (g_mount_thread) {
        WaitForSingleObject(g_mount_thread, 5000);
        CloseHandle(g_mount_thread);
        g_mount_thread = NULL;
    }
    if (g_ready_evt) CloseHandle(g_ready_evt);
    if (g_done_evt) CloseHandle(g_done_evt);
    g_ready_evt = g_done_evt = NULL;
    g_mounted = 0;
    InterlockedExchange(&g_ready, 0);
    InterlockedExchange(&g_done, 0);
    return 0;
}



