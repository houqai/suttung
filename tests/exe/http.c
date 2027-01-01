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

static DWORD chain_errors(const CERT_CONTEXT *c, HCERTSTORE more, FILETIME *time, const char *usage) {
    CERT_CHAIN_PARA wishes = {.cbSize = sizeof wishes};
    wishes.RequestedUsage.Usage.cUsageIdentifier = usage != NULL;
    wishes.RequestedUsage.Usage.rgpszUsageIdentifier = (char **)&usage;
    const CERT_CHAIN_CONTEXT *chain = NULL;
    if (!CertGetCertificateChain(NULL, c, time, more, &wishes, CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL, NULL, &chain))
        return ~0u;
    DWORD errors = chain->TrustStatus.dwErrorStatus;
    const CERT_SIMPLE_CHAIN *simple = chain->rgpChain[0];
    const CERT_CHAIN_ELEMENT *first = simple->rgpElement[0];
    if (chain->cbSize != sizeof *chain || chain->cChain != 1 || simple->cbSize != sizeof *simple || !simple->cElement ||
        simple->TrustStatus.dwErrorStatus != errors || first->cbSize != sizeof *first ||
        first->pCertContext->cbCertEncoded != c->cbCertEncoded)
        errors = ~0u;
    CertFreeCertificateChain(chain);
    return errors;
}
/// A certificate of nobody, only for the servers a.test, *.b.test and 1.2.3.4.
static const BYTE for_servers[] = {
    0x30, 0x82, 0x01, 0x54, 0x30, 0x81, 0xfb, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x09, 0x00, 0xd8, 0x4f, 0x66, 0xfc,
    0x7e, 0xcf, 0xe8, 0xe7, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x30, 0x11, 0x31,
    0x0f, 0x30, 0x0d, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x06, 0x61, 0x2e, 0x74, 0x65, 0x73, 0x74, 0x30, 0x20, 0x17,
    0x0d, 0x32, 0x36, 0x31, 0x32, 0x33, 0x31, 0x32, 0x33, 0x33, 0x39, 0x34, 0x35, 0x5a, 0x18, 0x0f, 0x32, 0x30, 0x35,
    0x31, 0x30, 0x38, 0x32, 0x32, 0x32, 0x33, 0x33, 0x39, 0x34, 0x35, 0x5a, 0x30, 0x11, 0x31, 0x0f, 0x30, 0x0d, 0x06,
    0x03, 0x55, 0x04, 0x03, 0x0c, 0x06, 0x61, 0x2e, 0x74, 0x65, 0x73, 0x74, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    0x04, 0x4a, 0x9f, 0x3a, 0xf5, 0x2f, 0xb0, 0x29, 0xb2, 0xbc, 0xeb, 0xe4, 0xf2, 0xa3, 0xdb, 0x72, 0x02, 0x51, 0x27,
    0xfe, 0x69, 0x1b, 0xc1, 0xab, 0x27, 0x93, 0x4f, 0xc6, 0xe7, 0xdb, 0x06, 0xb4, 0x72, 0xde, 0xd3, 0x17, 0xe8, 0x3d,
    0xd9, 0x87, 0xec, 0x24, 0x5f, 0xcf, 0x2e, 0x31, 0xb7, 0x53, 0xdf, 0x3c, 0x67, 0xd8, 0xe7, 0xcb, 0xfe, 0x8c, 0x69,
    0xd8, 0x8c, 0x81, 0xfc, 0x2a, 0xc4, 0x6b, 0x8b, 0xa3, 0x3a, 0x30, 0x38, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1d, 0x25,
    0x04, 0x0c, 0x30, 0x0a, 0x06, 0x08, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x30, 0x21, 0x06, 0x03, 0x55,
    0x1d, 0x11, 0x04, 0x1a, 0x30, 0x18, 0x82, 0x06, 0x61, 0x2e, 0x74, 0x65, 0x73, 0x74, 0x82, 0x08, 0x2a, 0x2e, 0x62,
    0x2e, 0x74, 0x65, 0x73, 0x74, 0x87, 0x04, 0x01, 0x02, 0x03, 0x04, 0x30, 0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce,
    0x3d, 0x04, 0x03, 0x02, 0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x20, 0x5b, 0x68, 0xd8, 0x54, 0x46, 0x26, 0xf5, 0x83,
    0x91, 0x3d, 0x1c, 0x58, 0x45, 0x45, 0xb8, 0x0c, 0x3c, 0x50, 0x4b, 0xa6, 0x38, 0xfe, 0x55, 0x7d, 0x58, 0xf9, 0x48,
    0x8c, 0x39, 0xb1, 0x7e, 0x21, 0x02, 0x21, 0x00, 0x9d, 0x74, 0x1b, 0xe6, 0x2d, 0xb3, 0x38, 0x31, 0x91, 0x49, 0x69,
    0xe3, 0x53, 0x17, 0x98, 0x9f, 0x27, 0x60, 0x62, 0xdb, 0x8c, 0xf0, 0x99, 0x80, 0xd8, 0x7d, 0x2a, 0x0c, 0xa2, 0xef,
    0x6f, 0x6f,
};
static DWORD policy_error(const CERT_CONTEXT *c, const WCHAR *host, DWORD ignored) {
    CERT_CHAIN_PARA wishes = {.cbSize = sizeof wishes};
    const CERT_CHAIN_CONTEXT *chain = NULL;
    if (!CertGetCertificateChain(NULL, c, NULL, NULL, &wishes, CERT_CHAIN_CACHE_ONLY_URL_RETRIEVAL, NULL, &chain))
        return ~0u;
    SSL_EXTRA_CERT_CHAIN_POLICY_PARA server = {{sizeof server}, AUTHTYPE_SERVER, ignored, (WCHAR *)host};
    CERT_CHAIN_POLICY_PARA policy = {.cbSize = sizeof policy, .pvExtraPolicyPara = &server};
    CERT_CHAIN_POLICY_STATUS status = {.cbSize = sizeof status, .dwError = 77};
    BOOL is_done = CertVerifyCertificateChainPolicy(CERT_CHAIN_POLICY_SSL, chain, &policy, &status);
    CertFreeCertificateChain(chain);
    return is_done ? status.dwError : ~0u;
}
/// An authority of macOS is trusted, but not in the far future, and not after a change.
static int chains(HCERTSTORE store) {
    const CERT_CONTEXT *c = NULL;
    while ((c = CertEnumCertificatesInStore(store, c)) && chain_errors(c, NULL, NULL, NULL)) {}
    CHECK(c);
    const CERT_CONTEXT *server = CertCreateCertificateContext(X509_ASN_ENCODING, for_servers, sizeof for_servers);
    const DWORD any_authority = 0x100; // SECURITY_FLAG_IGNORE_UNKNOWN_CA
    CHECK(policy_error(server, L"a.test", 0) == (DWORD)CERT_E_UNTRUSTEDROOT);
    CHECK(policy_error(server, L"a.test", any_authority) == 0 && policy_error(server, L"x.B.test", any_authority) == 0);
    CHECK(policy_error(server, L"1.2.3.4", any_authority) == 0);
    CHECK(policy_error(server, L"b.test", any_authority) == (DWORD)CERT_E_CN_NO_MATCH);
    CHECK(policy_error(server, L"1.2.3.5", any_authority) == (DWORD)CERT_E_CN_NO_MATCH);
    CHECK(policy_error(server, L"b.test", any_authority | 0x1000) == 0); // SECURITY_FLAG_IGNORE_CERT_CN_INVALID
    CHECK(chain_errors(server, NULL, NULL, szOID_PKIX_KP_SERVER_AUTH) == CERT_TRUST_IS_UNTRUSTED_ROOT);
    DWORD both = CERT_TRUST_IS_UNTRUSTED_ROOT | CERT_TRUST_IS_NOT_VALID_FOR_USAGE;
    CHECK(chain_errors(server, NULL, NULL, szOID_PKIX_KP_EMAIL_PROTECTION) == both && CertFreeCertificateContext(server));
    // An authority may sign certificates. Its extensions say so.
    BYTE usage[2] = {9, 9};
    CERT_INFO *info = c->pCertInfo;
    CHECK(info->cExtension > 0 && CertVerifyTimeValidity(NULL, info) == 0);
    for (DWORD i = 0; i < info->cExtension; i++) {
        CHECK(!strncmp(info->rgExtension[i].pszObjId, "2.5.29.", 7) || strchr(info->rgExtension[i].pszObjId, '.'));
        if (!strcmp(info->rgExtension[i].pszObjId, szOID_KEY_USAGE)) {
            CHECK(CertGetIntendedKeyUsage(X509_ASN_ENCODING, info, usage, 2) && usage[1] == 0);
            CHECK(usage[0] & CERT_KEY_CERT_SIGN_KEY_USAGE);
        }
    }
    CERT_EXTENSION *last = &info->rgExtension[info->cExtension - 1];
    CHECK(CertFindExtension(last->pszObjId, info->cExtension, info->rgExtension) == last && last->Value.cbData);
    CHECK(!CertFindExtension("1.2.3", info->cExtension, info->rgExtension));
    FILETIME old = {0, 0x01000000}; // in the year 1829
    CHECK(CertVerifyTimeValidity(&old, info) == -1);
    CHECK(CertCompareCertificateName(X509_ASN_ENCODING, &info->Issuer, &info->Subject)); // it has signed itself
    CHECK(!CertFindChainInStore(store, X509_ASN_ENCODING, 0, CERT_CHAIN_FIND_BY_ISSUER, NULL, NULL));
    // A program must not believe that it can take part in the checks, or that a signature is good.
    CHECK(!CryptInstallOIDFunctionAddress(NULL, X509_ASN_ENCODING, CRYPT_OID_VERIFY_REVOCATION_FUNC, 0, NULL, 0));
    CHECK(!CryptVerifyCertificateSignatureEx(0, X509_ASN_ENCODING, CRYPT_VERIFY_CERT_SIGN_SUBJECT_CERT, (void *)c,
                                             CRYPT_VERIFY_CERT_SIGN_ISSUER_CERT, (void *)c, 0, NULL));
    FILETIME late = {0, 0x02400000}; // in the year 2119
    CHECK(CertVerifyTimeValidity(&late, info) == 1);
    CHECK(chain_errors(c, NULL, &late, NULL) == CERT_TRUST_IS_NOT_TIME_VALID);
    BYTE *der = malloc(c->cbCertEncoded);
    memcpy(der, c->pbCertEncoded, c->cbCertEncoded);
    der[c->cbCertEncoded - 9] ^= 1;
    const CERT_CONTEXT *changed = CertCreateCertificateContext(X509_ASN_ENCODING, der, c->cbCertEncoded);
    HCERTSTORE memory = CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, NULL);
    CHECK(changed && CertAddCertificateContextToStore(memory, changed, CERT_STORE_ADD_ALWAYS, NULL));
    CHECK(!CertAddCertificateContextToStore(memory, changed, CERT_STORE_ADD_NEW, NULL));
    DWORD errors = chain_errors(changed, memory, NULL, NULL);
    CHECK(errors != ~0u && errors & (CERT_TRUST_IS_UNTRUSTED_ROOT | CERT_TRUST_IS_PARTIAL_CHAIN));
    free(der);
    return !(CertFreeCertificateContext(changed) && CertFreeCertificateContext(c) && CertCloseStore(memory, 0));
}
static int roots(void) {
    HCERTSTORE store = CertOpenSystemStoreA(0, "ROOT");
    int n = 0;
    for (const CERT_CONTEXT *c = NULL; (c = CertEnumCertificatesInStore(store, c)); n++)
        CHECK(c->cbCertEncoded > 100 && c->pbCertEncoded[0] == 0x30);
    CHECK(n > 50 && !chains(store) && CertCloseStore(store, 0));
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
    char coded[80];
    len = 0;
    CHECK(CryptBinaryToStringA((const BYTE *)"abcd", 4, CRYPT_STRING_BASE64, NULL, &len) && len == 11);
    CHECK(CryptBinaryToStringA((const BYTE *)"abcd", 4, CRYPT_STRING_BASE64, coded, &len) && len == 10 && !strcmp(coded, "YWJjZA==\r\n"));
    len = 8;
    CHECK(!CryptBinaryToStringA((const BYTE *)"abcd", 4, CRYPT_STRING_BASE64 | CRYPT_STRING_NOCRLF, coded, &len));
    CHECK(GetLastError() == ERROR_MORE_DATA && len == 9);
    len = sizeof coded;
    CHECK(CryptBinaryToStringA((const BYTE *)"abcdefghi", 9, CRYPT_STRING_HEX | CRYPT_STRING_NOCRLF, coded, &len));
    CHECK(!strcmp(coded, "61 62 63 64 65 66 67 68  69"));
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
