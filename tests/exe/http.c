// winhttp with a small server on the loopback, and the certificates that the system trusts.
#include <winsock2.h>
#include <windows.h>
#include <winhttp.h>
#include <wincrypt.h>
#include <dpapi.h>
#include <process.h>
#include <stdio.h>

#define CHECK(x) do { if (!(x)) { printf("FAIL line %d, error %lu: %s\n", __LINE__, GetLastError(), #x); return 1; } } while (0)

static SOCKET listener;
static int port;
static char seen[8192];

static unsigned __stdcall serve(void *unused) {
    for (;;) {
        SOCKET s = accept(listener, NULL, NULL);
        if (s == INVALID_SOCKET) return 0;
        char in[8192];
        int n = 0, got;
        char *end = NULL;
        while (!end && (got = recv(s, in + n, sizeof in - 1 - n, 0)) > 0) in[n += got] = 0, end = strstr(in, "\r\n\r\n");
        char *length = strstr(in, "Content-Length: ");
        int body = length ? atoi(length + 16) : 0;
        while (end && n < end + 4 - in + body && (got = recv(s, in + n, sizeof in - 1 - n, 0)) > 0) in[n += got] = 0;
        strcpy(seen, in);
        const char *out = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        if (strstr(in, " /pieces")) {
            out = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nX-Two: a\r\nX-Two: b\r\nConnection: close\r\n\r\n5\r\nhello\r\n";
            send(s, out, strlen(out), 0);
            Sleep(60);
            out = "6\r\n world\r\n0\r\n\r\n";
        } else if (strstr(in, " /post")) {
            out = "HTTP/1.1 201 Created\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
        } else if (strstr(in, " /away")) {
            out = "HTTP/1.1 302 Found\r\nLocation: /pieces?x=1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        } else if (strstr(in, " /slow")) {
            Sleep(700);
        }
        send(s, out, strlen(out), 0);
        shutdown(s, SD_SEND);
        while (recv(s, in, sizeof in, 0) > 0) {}
        closesocket(s);
    }
}

static int read_all(HINTERNET r, char *out) {
    DWORD n, total = 0;
    while (WinHttpQueryDataAvailable(r, &n) && n) {
        if (!WinHttpReadData(r, out + total, n, &n)) return -1;
        total += n;
    }
    out[total] = 0;
    return total;
}
static DWORD status(HINTERNET r) {
    DWORD value = 0, len = 4;
    WinHttpQueryHeaders(r, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, NULL, &value, &len, NULL);
    return value;
}

static int waiting(void) {
    HINTERNET s = WinHttpOpen(L"tester/1", WINHTTP_ACCESS_TYPE_NO_PROXY, NULL, NULL, 0);
    HINTERNET c = WinHttpConnect(s, L"127.0.0.1", port, 0);
    HINTERNET r = WinHttpOpenRequest(c, NULL, L"/pieces", NULL, NULL, NULL, 0);
    char body[256];
    WCHAR text[256];
    DWORD len = sizeof text, index = 0;
    CHECK(s && c && r);
    CHECK(!WinHttpReceiveResponse(r, NULL) && GetLastError() == ERROR_WINHTTP_INCORRECT_HANDLE_STATE);
    CHECK(WinHttpAddRequestHeaders(r, L"X-Own: 1\r\nX-More: 2", -1, WINHTTP_ADDREQ_FLAG_ADD));
    CHECK(WinHttpSendRequest(r, NULL, 0, NULL, 0, 0, 0) && WinHttpReceiveResponse(r, NULL) && status(r) == 200);
    CHECK(read_all(r, body) == 11 && !strcmp(body, "hello world"));
    CHECK(!strncmp(seen, "GET /pieces HTTP/1.1\r\n", 22) && strstr(seen, "X-Own: 1\r\n") && strstr(seen, "X-More: 2\r\n"));
    CHECK(strstr(seen, "User-Agent: tester/1\r\n"));
    CHECK(WinHttpQueryHeaders(r, WINHTTP_QUERY_STATUS_TEXT, NULL, text, &len, NULL) && !wcscmp(text, L"OK") && len == 4);
    len = 2;
    CHECK(!WinHttpQueryHeaders(r, WINHTTP_QUERY_CUSTOM, L"x-two", text, &len, &index) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(len >= 4 && !index);
    CHECK(WinHttpQueryHeaders(r, WINHTTP_QUERY_CUSTOM, L"x-two", text, &len, &index) && text[0] == 'a' && index == 1);
    len = sizeof text;
    CHECK(!WinHttpQueryHeaders(r, WINHTTP_QUERY_CUSTOM, L"x-none", text, &len, NULL) && GetLastError() == ERROR_WINHTTP_HEADER_NOT_FOUND);
    CHECK(WinHttpCloseHandle(r) && !WinHttpCloseHandle(r));

    r = WinHttpOpenRequest(c, L"POST", L"/post", NULL, NULL, NULL, 0);
    DWORD n = 0;
    CHECK(WinHttpSendRequest(r, L"Content-Type: a/b", -1, "one ", 4, 7, 0) && WinHttpWriteData(r, "two", 3, &n) && n == 3);
    CHECK(WinHttpReceiveResponse(r, NULL) && status(r) == 201 && read_all(r, body) == 2);
    CHECK(strstr(seen, "Content-Length: 7\r\n") && strstr(seen, "\r\n\r\none two") && strstr(seen, "Content-Type: a/b\r\n"));
    WinHttpCloseHandle(r);

    // Nobody is there
    SOCKET other = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in at = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    int size = sizeof at;
    CHECK(!bind(other, (void *)&at, sizeof at) && !getsockname(other, (void *)&at, &size));
    HINTERNET nobody = WinHttpConnect(s, L"127.0.0.1", ntohs(at.sin_port), 0);
    r = WinHttpOpenRequest(nobody, L"GET", L"/", NULL, NULL, NULL, 0);
    CHECK(WinHttpSendRequest(r, NULL, 0, NULL, 0, 0, 0));
    CHECK(!WinHttpReceiveResponse(r, NULL) && GetLastError() == ERROR_WINHTTP_CANNOT_CONNECT);
    WinHttpCloseHandle(r), WinHttpCloseHandle(nobody), closesocket(other);

    // Sent somewhere else
    r = WinHttpOpenRequest(c, L"GET", L"/away", NULL, NULL, NULL, 0);
    CHECK(WinHttpSendRequest(r, NULL, 0, NULL, 0, 0, 0) && WinHttpReceiveResponse(r, NULL) && status(r) == 200);
    len = sizeof text;
    CHECK(WinHttpQueryOption(r, WINHTTP_OPTION_URL, text, &len) && wcsstr(text, L"/pieces?x=1") && read_all(r, body) == 11);
    WinHttpCloseHandle(r);
    r = WinHttpOpenRequest(c, L"GET", L"/away", NULL, NULL, NULL, 0);
    DWORD never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
    CHECK(WinHttpSetOption(r, WINHTTP_OPTION_REDIRECT_POLICY, &never, 4));
    CHECK(WinHttpSendRequest(r, NULL, 0, NULL, 0, 0, 0) && WinHttpReceiveResponse(r, NULL) && status(r) == 302);
    WinHttpCloseHandle(r);

    r = WinHttpOpenRequest(c, L"GET", L"/slow", NULL, NULL, NULL, 0);
    CHECK(WinHttpSetTimeouts(r, 100, 100, 100, 100) && WinHttpSendRequest(r, NULL, 0, NULL, 0, 0, 0));
    CHECK(!WinHttpReceiveResponse(r, NULL) && GetLastError() == ERROR_WINHTTP_TIMEOUT);
    WinHttpCloseHandle(r), WinHttpCloseHandle(c), WinHttpCloseHandle(s);
    return 0;
}

static HANDLE ended;
static char answer[256];
static int answer_len, errors, thread_differs;
static DWORD main_thread, last_error;
static void CALLBACK news(HINTERNET h, DWORD_PTR context, DWORD what, void *info, DWORD len) {
    thread_differs |= GetCurrentThreadId() != main_thread;
    if (what == WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING) { SetEvent(ended); return; }
    if (context != 1234) errors++;
    BOOL ok = TRUE;
    switch (what) {
    case WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE: ok = WinHttpReceiveResponse(h, NULL); break;
    case WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE: ok = status(h) == 200 && WinHttpQueryDataAvailable(h, NULL); break;
    case WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE:
        if (*(DWORD *)info) ok = WinHttpReadData(h, answer + answer_len, *(DWORD *)info, NULL);
        else WinHttpCloseHandle(h);
        break;
    case WINHTTP_CALLBACK_STATUS_READ_COMPLETE:
        if (info != answer + answer_len) errors++;
        answer_len += len;
        ok = WinHttpQueryDataAvailable(h, NULL);
        break;
    case WINHTTP_CALLBACK_STATUS_REQUEST_ERROR: last_error = ((WINHTTP_ASYNC_RESULT *)info)->dwError; break;
    }
    if (!ok) errors++;
}
static int background(void) {
    main_thread = GetCurrentThreadId();
    ended = CreateEventA(NULL, FALSE, FALSE, NULL);
    HINTERNET s = WinHttpOpen(NULL, WINHTTP_ACCESS_TYPE_NO_PROXY, NULL, NULL, WINHTTP_FLAG_ASYNC);
    HINTERNET c = WinHttpConnect(s, L"127.0.0.1", port, 0);
    HINTERNET r = WinHttpOpenRequest(c, L"GET", L"pieces", NULL, NULL, NULL, 0);
    CHECK(WinHttpSetStatusCallback(r, news, WINHTTP_CALLBACK_FLAG_ALL_NOTIFICATIONS & ~WINHTTP_CALLBACK_FLAG_HANDLES | WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING, 0) == NULL);
    CHECK(WinHttpSendRequest(r, NULL, 0, NULL, 0, 0, 1234));
    CHECK(!WaitForSingleObject(ended, 5000));
    CHECK(!errors && !last_error && thread_differs && answer_len == 11 && !memcmp(answer, "hello world", 11));
    // Closing ends what is going on.
    r = WinHttpOpenRequest(c, L"GET", L"/slow", NULL, NULL, NULL, 0);
    WinHttpSetStatusCallback(r, news, WINHTTP_CALLBACK_FLAG_ALL_NOTIFICATIONS, 0);
    CHECK(WinHttpSendRequest(r, NULL, 0, NULL, 0, 0, 1234));
    Sleep(150);
    ULONGLONG start = GetTickCount64();
    CHECK(WinHttpCloseHandle(r) && !WaitForSingleObject(ended, 5000) && GetTickCount64() - start < 400);
    CHECK(last_error == ERROR_WINHTTP_OPERATION_CANCELLED);
    WinHttpCloseHandle(c), WinHttpCloseHandle(s);
    return 0;
}

static int addresses(void) {
    URL_COMPONENTS u = {.dwStructSize = sizeof u, .dwSchemeLength = -1, .dwHostNameLength = -1, .dwUrlPathLength = -1, .dwExtraInfoLength = -1};
    const WCHAR *url = L"https://me:pw@example.test:8443/a/b?c=d";
    CHECK(WinHttpCrackUrl(url, 0, 0, &u) && u.nScheme == INTERNET_SCHEME_HTTPS && u.nPort == 8443);
    CHECK(u.lpszHostName == url + 14 && u.dwHostNameLength == 12 && u.dwUrlPathLength == 4 && !wcscmp(u.lpszExtraInfo, L"?c=d"));
    WCHAR host[32], path[32];
    URL_COMPONENTS v = {.dwStructSize = sizeof v, .lpszHostName = host, .dwHostNameLength = 32, .lpszUrlPath = path, .dwUrlPathLength = 32};
    CHECK(WinHttpCrackUrl(L"http://example.test/x?y", 0, 0, &v) && v.nPort == 80 && !wcscmp(host, L"example.test") && !wcscmp(path, L"/x?y"));
    CHECK(!WinHttpCrackUrl(L"ftp://example.test/", 0, 0, &v) && GetLastError() == ERROR_WINHTTP_UNRECOGNIZED_SCHEME);
    return 0;
}

static int roots(void) {
    HCERTSTORE store = CertOpenSystemStoreA(0, "ROOT");
    int n = 0;
    for (const CERT_CONTEXT *c = NULL; (c = CertEnumCertificatesInStore(store, c)); n++)
        CHECK(c->cbCertEncoded > 100 && c->pbCertEncoded[0] == 0x30);
    CHECK(n > 50 && CertCloseStore(store, 0));
    store = CertOpenStore(CERT_STORE_PROV_SYSTEM_W, 0, 0, CERT_SYSTEM_STORE_CURRENT_USER, L"Root");
    const CERT_CONTEXT *c = CertEnumCertificatesInStore(store, NULL);
    CHECK(c);
    const CERT_CONTEXT *copy = CertCreateCertificateContext(X509_ASN_ENCODING, c->pbCertEncoded, c->cbCertEncoded);
    CHECK(copy && copy->cbCertEncoded == c->cbCertEncoded && copy->pbCertEncoded != c->pbCertEncoded);
    HCERTSTORE memory = CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, NULL);
    PCCERT_CONTEXT added = NULL;
    const BYTE *der = c->pbCertEncoded;
    DWORD size = c->cbCertEncoded;
    CHECK(memory && CertAddEncodedCertificateToStore(memory, 1, der, size, CERT_STORE_ADD_NEW, &added));
    CHECK(added && added->hCertStore == memory && added->pbCertEncoded != der);
    CHECK(!CertAddEncodedCertificateToStore(memory, 1, der, size, CERT_STORE_ADD_NEW, NULL));
    CHECK(GetLastError() == CRYPT_E_EXISTS);
    CHECK(!CertAddEncodedCertificateToStore(memory, 1, der, size, CERT_STORE_ADD_NEWER, NULL));
    CHECK(GetLastError() == CRYPT_E_EXISTS);
    CHECK(!CertAddEncodedCertificateToStore(memory, 1, der, size - 1, CERT_STORE_ADD_ALWAYS, NULL));
    CHECK(!CertAddEncodedCertificateToStore(memory, 0, der, size, CERT_STORE_ADD_ALWAYS, NULL));
    CHECK(CertAddEncodedCertificateToStore(memory, 1, der, size, CERT_STORE_ADD_USE_EXISTING, NULL));
    CHECK(CertAddEncodedCertificateToStore(memory, 1, der, size, CERT_STORE_ADD_REPLACE_EXISTING, NULL));
    CHECK(CertAddEncodedCertificateToStore(memory, 1, der, size, CERT_STORE_ADD_ALWAYS, NULL));
    PCCERT_CONTEXT entry = CertEnumCertificatesInStore(memory, NULL);
    CHECK(entry && (entry = CertEnumCertificatesInStore(memory, entry)));
    CHECK(!CertEnumCertificatesInStore(memory, entry) && GetLastError() == CRYPT_E_NOT_FOUND);
    CHECK(CertCloseStore(memory, 0));
    CHECK(added->cbCertEncoded == size && !memcmp(added->pbCertEncoded, der, size));
    CHECK(CertFreeCertificateContext(added));
    BYTE hash[32], other[32];
    DWORD len = 1;
    CHECK(!CertGetCertificateContextProperty(copy, 107, hash, &len) && GetLastError() == ERROR_MORE_DATA && len == 32);
    CHECK(CertGetCertificateContextProperty(copy, 107, hash, &len));
    CHECK(CertGetCertificateContextProperty(c, 107, other, &len) && !memcmp(hash, other, len));
    CHECK(CertGetCertificateContextProperty(copy, CERT_SHA1_HASH_PROP_ID, NULL, &len) && len == 20);
    CHECK(CertGetCertificateContextProperty(copy, CERT_MD5_HASH_PROP_ID, NULL, &len) && len == 16);
    DWORD chars = CertNameToStrW(X509_ASN_ENCODING, &copy->pCertInfo->Subject, CERT_X500_NAME_STR, NULL, 0);
    CHECK(chars > 1);
    WCHAR *name = CryptMemAlloc(chars * sizeof(WCHAR));
    CHECK(name && CertNameToStrW(1, &copy->pCertInfo->Subject, 3, name, chars) == chars && name[chars-1] == 0);
    CHECK(CertNameToStrA(1, &copy->pCertInfo->Subject, 3, NULL, 0) > 1);
    name = CryptMemRealloc(name, chars * 4);
    CHECK(name && name[0]);
    CryptMemFree(name);
    CHECK(CertFreeCertificateContext(copy));
    len = sizeof hash;
    CHECK(CryptStringToBinaryW(L"YWJj", 0, CRYPT_STRING_BASE64, hash, &len, NULL, NULL));
    CHECK(len == 3 && !memcmp(hash, "abc", 3));
    DATA_BLOB plain = {3, hash}, sealed = {0};
    CHECK(!CryptProtectData(&plain, NULL, NULL, NULL, NULL, 0, &sealed) && !sealed.pbData);
    CHECK(!CryptUnprotectData(&plain, NULL, NULL, NULL, NULL, 0, &sealed) && !sealed.pbData);
    CHECK(c && CertFreeCertificateContext(c) && CertCloseStore(store, 0));
    store = CertOpenSystemStoreW(0, L"MY");
    CHECK(store && !CertEnumCertificatesInStore(store, NULL) && CertCloseStore(store, 0));
    return 0;
}

int main(void) {
    WSADATA data;
    WSAStartup(MAKEWORD(2, 2), &data);
    listener = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in at = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    int len = sizeof at;
    CHECK(!bind(listener, (void *)&at, sizeof at) && !listen(listener, 5) && !getsockname(listener, (void *)&at, &len));
    port = ntohs(at.sin_port);
    _beginthreadex(NULL, 0, serve, NULL, 0, NULL);
    if (waiting() || background() || addresses() || roots()) return 1;
    return 42;
}
