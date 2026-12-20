/*
 * RustDrive - pure C native helpers for Windows.
 *
 *  - DPAPI protect / unprotect (session + encryption key at rest)
 *  - Windows service start (WebClient for the native WebDAV redirector)
 *  - Drive mapping / unmapping via "net use" and drive letter probing
 *
 * Compiled by build.rs with gcc and linked as a static library.
 */
#define WIN32_LEAN_AND_MEAN
#define UNICODE
#define _UNICODE
#include <windows.h>
#include <wincrypt.h>
#include <wchar.h>
#include <stdlib.h>
#include <string.h>

/* ---------- DPAPI ---------- */

__declspec(dllexport)
int wd_dpapi_protect(const unsigned char *in, int in_len,
                     unsigned char **out, int *out_len) {
    DATA_BLOB din, dout;
    if (!in || in_len <= 0 || !out || !out_len) return 0;
    din.pbData = (BYTE *)in;
    din.cbData = (DWORD)in_len;
    if (!CryptProtectData(&din, L"RustDrive", NULL, NULL, NULL,
                          CRYPTPROTECT_UI_FORBIDDEN, &dout))
        return 0;
    *out = (unsigned char *)malloc(dout.cbData);
    if (!*out) {
        LocalFree(dout.pbData);
        return 0;
    }
    memcpy(*out, dout.pbData, dout.cbData);
    *out_len = (int)dout.cbData;
    LocalFree(dout.pbData);
    return 1;
}

__declspec(dllexport)
int wd_dpapi_unprotect(const unsigned char *in, int in_len,
                       unsigned char **out, int *out_len) {
    DATA_BLOB din, dout;
    if (!in || in_len <= 0 || !out || !out_len) return 0;
    din.pbData = (BYTE *)in;
    din.cbData = (DWORD)in_len;
    if (!CryptUnprotectData(&din, NULL, NULL, NULL, NULL,
                            CRYPTPROTECT_UI_FORBIDDEN, &dout))
        return 0;
    *out = (unsigned char *)malloc(dout.cbData);
    if (!*out) {
        LocalFree(dout.pbData);
        return 0;
    }
    memcpy(*out, dout.pbData, dout.cbData);
    *out_len = (int)dout.cbData;
    LocalFree(dout.pbData);
    return 1;
}

__declspec(dllexport)
void wd_free(void *p) {
    if (p) free(p);
}

/* ---------- Services ---------- */

__declspec(dllexport)
int wd_start_service(const wchar_t *name) {
    SC_HANDLE scm, svc;
    int ok = 0;
    if (!name) return 0;
    scm = OpenSCManagerW(NULL, NULL, SC_MANAGER_CONNECT);
    if (!scm) return 0;
    svc = OpenServiceW(scm, name, SERVICE_START | SERVICE_QUERY_STATUS);
    if (svc) {
        if (StartServiceW(svc, 0, NULL)) ok = 1;
        else {
            SERVICE_STATUS st;
            if (QueryServiceStatus(svc, &st) &&
                (st.dwCurrentState == SERVICE_RUNNING ||
                 st.dwCurrentState == SERVICE_START_PENDING))
                ok = 1;
        }
        CloseServiceHandle(svc);
    }
    CloseServiceHandle(scm);
    return ok;
}

/* ---------- Processes ---------- */

/* Run a command line (CreateProcessW, no window), wait, return exit code.
 * If out != NULL, captures combined stdout+stderr as UTF-8 (best effort). */
__declspec(dllexport)
int wd_run_hidden(const wchar_t *cmdline, char *out, int out_cap) {
    SECURITY_ATTRIBUTES sa;
    HANDLE rd = NULL, wr = NULL;
    STARTUPINFOW si;
    PROCESS_INFORMATION pi;
    wchar_t *mutable_cmd;
    size_t n;
    DWORD code = 1, got = 0;
    int written = 0;

    if (!cmdline) return -1;
    if (out_cap > 0 && out) {
        sa.nLength = sizeof(sa);
        sa.lpSecurityDescriptor = NULL;
        sa.bInheritHandle = TRUE;
        if (!CreatePipe(&rd, &wr, &sa, 0)) {
            rd = wr = NULL;
        } else {
            SetHandleInformation(rd, HANDLE_FLAG_INHERIT, 0);
        }
    }
    n = wcslen(cmdline) + 1;
    mutable_cmd = (wchar_t *)malloc(n * sizeof(wchar_t));
    if (!mutable_cmd) return -1;
    memcpy(mutable_cmd, cmdline, n * sizeof(wchar_t));

    ZeroMemory(&si, sizeof(si));
    si.cb = sizeof(si);
    si.dwFlags = STARTF_USESHOWWINDOW;
    si.wShowWindow = SW_HIDE;
    if (rd) {
        si.dwFlags |= STARTF_USESTDHANDLES;
        si.hStdOutput = wr;
        si.hStdError = wr;
        si.hStdInput = GetStdHandle(STD_INPUT_HANDLE);
    }
    ZeroMemory(&pi, sizeof(pi));
    if (CreateProcessW(NULL, mutable_cmd, NULL, NULL, rd != NULL,
                       CREATE_NO_WINDOW, NULL, NULL, &si, &pi)) {
        DWORD waited_timeout = 0;
        ULONGLONG deadline = GetTickCount64() + 12000;
        if (wr) {
            CloseHandle(wr);
            wr = NULL;
        }
        if (rd && out && out_cap > 1) {
            char buf[1024];
            DWORD avail = 0, i;
            for (;;) {
                if (!PeekNamedPipe(rd, NULL, 0, NULL, &avail, NULL)) break;
                if (avail == 0) {
                    if (WaitForSingleObject(pi.hProcess, 50) == WAIT_OBJECT_0) {
                        if (!PeekNamedPipe(rd, NULL, 0, NULL, &avail, NULL) || avail == 0)
                            break;
                    } else if (GetTickCount64() >= deadline) {
                        TerminateProcess(pi.hProcess, 1);
                        WaitForSingleObject(pi.hProcess, 2000);
                        code = WAIT_TIMEOUT;
                        waited_timeout = 1;
                        break;
                    } else {
                        continue;
                    }
                }
                if (!ReadFile(rd, buf, sizeof(buf), &got, NULL) || got == 0) break;
                for (i = 0; i < got && written < out_cap - 1; i++)
                    out[written++] = buf[i];
                if (GetTickCount64() >= deadline) {
                    TerminateProcess(pi.hProcess, 1);
                    WaitForSingleObject(pi.hProcess, 2000);
                    code = WAIT_TIMEOUT;
                    waited_timeout = 1;
                    break;
                }
            }
        }
        if (!waited_timeout) {
            ULONGLONG now = GetTickCount64();
            DWORD rem = (now < deadline) ? (DWORD)(deadline - now) : 0;
            if (WaitForSingleObject(pi.hProcess, rem) == WAIT_TIMEOUT) {
                TerminateProcess(pi.hProcess, 1);
                WaitForSingleObject(pi.hProcess, 2000);
                code = WAIT_TIMEOUT;
            } else {
                GetExitCodeProcess(pi.hProcess, &code);
            }
        }
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
    } else {
        code = (DWORD)-1;
    }
    if (wr) CloseHandle(wr);
    if (rd) CloseHandle(rd);
    free(mutable_cmd);
    if (out && out_cap > 0) out[written] = '\0';
    return (int)code;
}

__declspec(dllexport)
int wd_drive_exists(wchar_t letter) {
    wchar_t root[4];
    root[0] = letter;
    root[1] = L':';
    root[2] = L'\\';
    root[3] = 0;
    return GetDriveTypeW(root) != DRIVE_NO_ROOT_DIR;
}
