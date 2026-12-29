// Sockets, on the loopback only.
#define _WIN32_WINNT 0x0A00
#include <winsock2.h>
#include <ws2tcpip.h>
#include <mswsock.h>
#include <iphlpapi.h>
#include <stdio.h>
#include <process.h>

#define CHECK(x) do { if (!(x)) { printf("FAIL line %d, error %lu: %s\n", __LINE__, GetLastError(), #x); return 1; } } while (0)

static struct sockaddr_in loopback(int port) {
    struct sockaddr_in a = {.sin_family = AF_INET, .sin_port = htons(port), .sin_addr.s_addr = htonl(INADDR_LOOPBACK)};
    return a;
}
static int port_of(SOCKET s) {
    struct sockaddr_in a;
    int len = sizeof a;
    if (getsockname(s, (void *)&a, &len) || len != sizeof a || a.sin_family != AF_INET) return -1;
    return ntohs(a.sin_port);
}
static SOCKET server(int *port) {
    SOCKET s = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
    struct sockaddr_in a = loopback(0);
    if (bind(s, (void *)&a, sizeof a) || listen(s, SOMAXCONN)) return INVALID_SOCKET;
    *port = port_of(s);
    return s;
}
// Two connected sockets.
static int make_pair(SOCKET out[2]) {
    int port;
    SOCKET s = server(&port);
    out[0] = socket(AF_INET, SOCK_STREAM, 0);
    struct sockaddr_in a = loopback(port);
    if (connect(out[0], (void *)&a, sizeof a)) return 0;
    int len = sizeof a;
    out[1] = accept(s, (void *)&a, &len);
    return out[1] != INVALID_SOCKET && ntohs(a.sin_port) == port_of(out[0]) && !closesocket(s);
}

static int blocking(void) {
    SOCKET p[2];
    char buf[64];
    CHECK(make_pair(p));
    CHECK(send(p[0], "hello", 5, 0) == 5);
    CHECK(recv(p[1], buf, sizeof buf, MSG_PEEK) == 5);
    u_long n = 0;
    CHECK(!ioctlsocket(p[1], FIONREAD, &n) && n == 5);
    CHECK(recv(p[1], buf, 2, 0) == 2 && recv(p[1], buf + 2, 3, MSG_WAITALL) == 3 && !memcmp(buf, "hello", 5));
    // Parts
    WSABUF parts[2] = {{3, "abc"}, {4, "defg"}};
    DWORD count = 0, flags = 0;
    CHECK(!WSASend(p[1], parts, 2, &count, 0, NULL, NULL) && count == 7);
    WSABUF in[2] = {{2, buf}, {20, buf + 10}};
    CHECK(!WSARecv(p[0], in, 2, &count, &flags, NULL, NULL) && count == 7);
    CHECK(!memcmp(buf, "ab", 2) && !memcmp(buf + 10, "cdefg", 5));
    // Timeouts
    DWORD ms = 60, len = sizeof ms;
    CHECK(!setsockopt(p[0], SOL_SOCKET, SO_RCVTIMEO, (void *)&ms, sizeof ms));
    ms = 0;
    CHECK(!getsockopt(p[0], SOL_SOCKET, SO_RCVTIMEO, (void *)&ms, (int *)&len) && ms == 60);
    ULONGLONG start = GetTickCount64();
    CHECK(recv(p[0], buf, 4, 0) == SOCKET_ERROR && WSAGetLastError() == WSAETIMEDOUT);
    CHECK(GetTickCount64() - start >= 45);
    // Without waiting
    u_long on = 1;
    CHECK(!ioctlsocket(p[0], FIONBIO, &on));
    CHECK(recv(p[0], buf, 4, 0) == SOCKET_ERROR && WSAGetLastError() == WSAEWOULDBLOCK);
    // Options
    BOOL yes = TRUE;
    CHECK(!setsockopt(p[0], IPPROTO_TCP, TCP_NODELAY, (void *)&yes, sizeof yes));
    int value = 0, size = sizeof value;
    CHECK(!getsockopt(p[0], IPPROTO_TCP, TCP_NODELAY, (void *)&value, &size) && value == 1);
    CHECK(!getsockopt(p[0], SOL_SOCKET, SO_TYPE, (void *)&value, &size) && value == SOCK_STREAM);
    struct linger linger = {1, 7}, was = {0};
    CHECK(!setsockopt(p[0], SOL_SOCKET, SO_LINGER, (void *)&linger, sizeof linger));
    size = sizeof was;
    CHECK(!getsockopt(p[0], SOL_SOCKET, SO_LINGER, (void *)&was, &size) && was.l_onoff == 1 && was.l_linger == 7);
    // The end
    CHECK(!shutdown(p[1], SD_SEND));
    CHECK(send(p[1], "x", 1, 0) == SOCKET_ERROR && WSAGetLastError() == WSAESHUTDOWN);
    on = 0;
    CHECK(!ioctlsocket(p[0], FIONBIO, &on) && recv(p[0], buf, 4, 0) == 0);
    CHECK(!closesocket(p[0]) && !closesocket(p[1]));
    CHECK(closesocket(p[0]) == SOCKET_ERROR && WSAGetLastError() == WSAENOTSOCK);
    CHECK(send(p[0], "x", 1, 0) == SOCKET_ERROR && WSAGetLastError() == WSAENOTSOCK);
    return 0;
}

static unsigned __stdcall close_later(void *s) {
    Sleep(80);
    closesocket((SOCKET)s);
    return 0;
}
static int closing(void) {
    SOCKET p[2];
    char c;
    CHECK(make_pair(p));
    HANDLE t = (HANDLE)_beginthreadex(NULL, 0, close_later, (void *)p[0], 0, NULL);
    CHECK(recv(p[0], &c, 1, 0) == SOCKET_ERROR);
    CHECK(WSAGetLastError() == WSAEINTR || WSAGetLastError() == WSAECONNABORTED);
    CHECK(!WaitForSingleObject(t, 5000) && recv(p[1], &c, 1, 0) == 0);
    closesocket(p[1]);
    return 0;
}

static int large(void) {
    enum { SIZE = 3 << 20 };
    SOCKET p[2];
    CHECK(make_pair(p));
    char *out = malloc(SIZE), *in = malloc(SIZE);
    for (int i = 0; i < SIZE; i++) out[i] = i * 7 + (i >> 9);
    // More than fits at once is sent in the background.
    WSABUF buf = {SIZE, out};
    OVERLAPPED o = {.hEvent = CreateEventA(NULL, TRUE, FALSE, NULL)};
    DWORD n, flags;
    CHECK(WSASend(p[0], &buf, 1, NULL, 0, &o, NULL) == SOCKET_ERROR && WSAGetLastError() == WSA_IO_PENDING);
    CHECK(!WSAGetOverlappedResult(p[0], &o, &n, FALSE, &flags) && WSAGetLastError() == WSA_IO_INCOMPLETE);
    for (int done = 0, got; done < SIZE; done += got) CHECK((got = recv(p[1], in + done, SIZE - done, 0)) > 0);
    CHECK(WSAGetOverlappedResult(p[0], &o, &n, TRUE, &flags) && n == SIZE && !memcmp(in, out, SIZE));
    CHECK(!WaitForSingleObject(o.hEvent, 0));
    closesocket(p[0]), closesocket(p[1]), free(in), free(out);
    return 0;
}

static int messages(void) {
    SOCKET a = socket(AF_INET, SOCK_DGRAM, 0), b = socket(AF_INET, SOCK_DGRAM, IPPROTO_UDP);
    struct sockaddr_in at = loopback(0), from;
    int len = sizeof from;
    char buf[2000] = {0};
    CHECK(getsockname(a, (void *)&from, &len) == SOCKET_ERROR && WSAGetLastError() == WSAEINVAL);
    CHECK(!bind(a, (void *)&at, sizeof at) && !bind(b, (void *)&at, sizeof at));
    at = loopback(port_of(b));
    CHECK(sendto(a, "one message", 11, 0, (void *)&at, sizeof at) == 11);
    len = sizeof from;
    CHECK(recvfrom(b, buf, sizeof buf, 0, (void *)&from, &len) == 11 && len == sizeof from);
    CHECK(from.sin_family == AF_INET && ntohs(from.sin_port) == port_of(a) && from.sin_addr.s_addr == htonl(INADDR_LOOPBACK));
    // One that is too long loses its rest.
    CHECK(sendto(a, "0123456789", 10, 0, (void *)&at, sizeof at) == 10 && sendto(a, "next", 4, 0, (void *)&at, sizeof at) == 4);
    CHECK(recv(b, buf, 4, 0) == SOCKET_ERROR && WSAGetLastError() == WSAEMSGSIZE && !memcmp(buf, "0123", 4));
    CHECK(recv(b, buf, sizeof buf, 0) == 4 && !memcmp(buf, "next", 4));
    // A large one
    static char big[60000], got[60000];
    memset(big, 'b', sizeof big);
    CHECK(sendto(a, big, sizeof big, 0, (void *)&at, sizeof at) == sizeof big);
    CHECK(recv(b, got, sizeof got, 0) == sizeof got && !memcmp(big, got, sizeof got));
    // With an address, even though it is connected
    CHECK(!connect(a, (void *)&at, sizeof at) && sendto(a, "again", 5, 0, (void *)&at, sizeof at) == 5);
    // In the background
    WSABUF in = {sizeof buf, buf};
    OVERLAPPED o = {.hEvent = CreateEventA(NULL, TRUE, FALSE, NULL)};
    DWORD n = 0, flags = 0;
    len = sizeof from;
    CHECK(recv(b, got, 5, 0) == 5);
    CHECK(WSARecvFrom(b, &in, 1, NULL, &flags, (void *)&from, &len, &o, NULL) == SOCKET_ERROR && WSAGetLastError() == WSA_IO_PENDING);
    from.sin_port = 0;
    CHECK(send(a, "later", 5, 0) == 5 && !WaitForSingleObject(o.hEvent, 5000));
    CHECK(WSAGetOverlappedResult(b, &o, &n, FALSE, &flags) && n == 5 && ntohs(from.sin_port) == port_of(a));
    closesocket(a), closesocket(b);
    return 0;
}

static int waiting(void) {
    SOCKET p[2];
    CHECK(make_pair(p));
    fd_set r, w, e;
    struct timeval none = {0, 0}, some = {0, 50000}, much = {5, 0};
    FD_ZERO(&r); FD_ZERO(&w); FD_ZERO(&e);
    FD_SET(p[0], &r); FD_SET(p[1], &r); FD_SET(p[0], &w); FD_SET(p[0], &e);
    CHECK(select(0, &r, &w, &e, &none) == 1 && !r.fd_count && w.fd_count == 1 && FD_ISSET(p[0], &w) && !e.fd_count);
    FD_SET(p[1], &r);
    ULONGLONG start = GetTickCount64();
    CHECK(select(0, &r, NULL, NULL, &some) == 0 && GetTickCount64() - start >= 35);
    CHECK(send(p[0], "x", 1, 0) == 1);
    FD_ZERO(&r); FD_SET(p[0], &r); FD_SET(p[1], &r);
    CHECK(select(0, &r, NULL, NULL, &much) == 1 && r.fd_count == 1 && r.fd_array[0] == p[1]);
    CHECK(select(0, NULL, NULL, NULL, &none) == SOCKET_ERROR && WSAGetLastError() == WSAEINVAL);
    WSAPOLLFD list[3] = {{p[0], POLLIN | POLLOUT}, {p[1], POLLIN}, {INVALID_SOCKET, POLLIN}};
    CHECK(WSAPoll(list, 3, 1000) == 2 && list[0].revents == POLLOUT && list[1].revents == POLLRDNORM && !list[2].revents);
    closesocket(p[0]);
    char c;
    CHECK(recv(p[1], &c, 1, 0) == 1);
    CHECK(WSAPoll(list + 1, 1, 1000) == 1 && list[1].revents & POLLHUP);

    // A connection in the background, and one that nobody takes
    int port;
    SOCKET s = server(&port), c1 = socket(AF_INET, SOCK_STREAM, 0), c2 = socket(AF_INET, SOCK_STREAM, 0);
    u_long on = 1;
    struct sockaddr_in at = loopback(port);
    CHECK(!ioctlsocket(c1, FIONBIO, &on) && !ioctlsocket(c2, FIONBIO, &on));
    CHECK(connect(c1, (void *)&at, sizeof at) == SOCKET_ERROR && WSAGetLastError() == WSAEWOULDBLOCK);
    FD_ZERO(&w); FD_ZERO(&e); FD_SET(c1, &w); FD_SET(c1, &e);
    CHECK(select(0, NULL, &w, &e, &much) == 1 && w.fd_count == 1);
    int error = 1, len = sizeof error;
    CHECK(!getsockopt(c1, SOL_SOCKET, SO_ERROR, (void *)&error, &len) && !error);
    CHECK(connect(c1, (void *)&at, sizeof at) == SOCKET_ERROR && WSAGetLastError() == WSAEISCONN);
    closesocket(s);
    if (connect(c2, (void *)&at, sizeof at) == SOCKET_ERROR && WSAGetLastError() == WSAEWOULDBLOCK) {
        FD_ZERO(&w); FD_ZERO(&e); FD_SET(c2, &w); FD_SET(c2, &e);
        CHECK(select(0, NULL, &w, &e, &much) == 1 && !w.fd_count && e.fd_count == 1);
        CHECK(!getsockopt(c2, SOL_SOCKET, SO_ERROR, (void *)&error, &len) && error == WSAECONNREFUSED);
    } else {
        CHECK(WSAGetLastError() == WSAECONNREFUSED);
    }
    SOCKET c3 = socket(AF_INET, SOCK_STREAM, 0);
    CHECK(connect(c3, (void *)&at, sizeof at) == SOCKET_ERROR && WSAGetLastError() == WSAECONNREFUSED);
    closesocket(c1), closesocket(c2), closesocket(c3), closesocket(p[1]);
    return 0;
}

// Waits for an event, and returns what has happened.
static long next(SOCKET s, WSAEVENT event) {
    WSANETWORKEVENTS e = {0};
    if (WSAWaitForMultipleEvents(1, &event, FALSE, 3000, FALSE) != WSA_WAIT_EVENT_0) return -1;
    if (WSAEnumNetworkEvents(s, event, &e)) return -2;
    for (int i = 0; i < FD_MAX_EVENTS; i++) if (e.iErrorCode[i]) return -100 - e.iErrorCode[i];
    return e.lNetworkEvents;
}
static int events(void) {
    int port;
    SOCKET s = server(&port), c = socket(AF_INET, SOCK_STREAM, 0);
    WSAEVENT se = WSACreateEvent(), ce = WSACreateEvent(), ae = WSACreateEvent();
    CHECK(!WSAEventSelect(s, se, FD_ACCEPT) && !WSAEventSelect(c, ce, FD_CONNECT | FD_READ | FD_WRITE | FD_CLOSE));
    CHECK(WaitForSingleObject(se, 30) == WAIT_TIMEOUT && WaitForSingleObject(ce, 0) == WAIT_TIMEOUT);
    u_long off = 0;
    CHECK(ioctlsocket(c, FIONBIO, &off) == SOCKET_ERROR && WSAGetLastError() == WSAEINVAL);
    struct sockaddr_in at = loopback(port);
    CHECK(connect(c, (void *)&at, sizeof at) == SOCKET_ERROR && WSAGetLastError() == WSAEWOULDBLOCK);
    CHECK(next(s, se) == FD_ACCEPT);
    long seen = 0;
    while (seen != (FD_CONNECT | FD_WRITE)) {
        long e = next(c, ce);
        CHECK(e >= 0);
        seen |= e;
    }
    SOCKET a = accept(s, NULL, NULL);
    CHECK(a != INVALID_SOCKET && !WSAEventSelect(a, ae, FD_READ | FD_CLOSE));
    CHECK(send(a, "abcd", 4, 0) == 4 && next(c, ce) == FD_READ);
    // It does not come again before the program reads, and comes at once if something is left.
    char buf[8];
    CHECK(WaitForSingleObject(ce, 50) == WAIT_TIMEOUT);
    CHECK(recv(c, buf, 2, 0) == 2 && next(c, ce) == FD_READ && recv(c, buf, 8, 0) == 2);
    CHECK(WaitForSingleObject(ce, 50) == WAIT_TIMEOUT);
    // The rest of the data comes before the end.
    CHECK(send(a, "z", 1, 0) == 1 && !closesocket(a));
    seen = 0;
    while (!(seen & FD_CLOSE)) {
        long e = next(c, ce);
        CHECK(e >= 0);
        seen |= e;
        if (e & FD_READ) recv(c, buf, 8, 0);
    }
    CHECK(seen == (FD_READ | FD_CLOSE) && recv(c, buf, 8, 0) == 0 && WaitForSingleObject(ce, 50) == WAIT_TIMEOUT);
    closesocket(c), closesocket(s);

    // Messages for a window
    WNDCLASSA class = {.lpfnWndProc = DefWindowProcA, .lpszClassName = "sockets"};
    CHECK(RegisterClassA(&class));
    HWND w = CreateWindowA("sockets", "", 0, 0, 0, 0, 0, HWND_MESSAGE, NULL, NULL, NULL);
    SOCKET p[2];
    MSG m = {0};
    CHECK(w && make_pair(p) && !WSAAsyncSelect(p[0], w, WM_USER + 5, FD_READ) && send(p[1], "q", 1, 0) == 1);
    for (int i = 0; i < 300 && !PeekMessageA(&m, w, WM_USER + 5, WM_USER + 5, PM_REMOVE); i++) Sleep(10);
    CHECK(m.message == WM_USER + 5 && m.wParam == p[0] && WSAGETSELECTEVENT(m.lParam) == FD_READ && !WSAGETSELECTERROR(m.lParam));
    closesocket(p[0]), closesocket(p[1]);
    return 0;
}

static int called;
static DWORD called_count;
static void CALLBACK routine(DWORD error, DWORD count, OVERLAPPED *o, DWORD flags) {
    called += !error && o->hEvent == (HANDLE)77;
    called_count = count;
}
static int ports(void) {
    HANDLE port = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 0);
    int number;
    SOCKET s = server(&number);
    CHECK(CreateIoCompletionPort((HANDLE)s, port, 11, 0) == port);
    GUID ids[] = {WSAID_ACCEPTEX, WSAID_CONNECTEX, WSAID_GETACCEPTEXSOCKADDRS};
    LPFN_ACCEPTEX accept_ex;
    LPFN_CONNECTEX connect_ex;
    LPFN_GETACCEPTEXSOCKADDRS addresses;
    void *out[] = {&accept_ex, &connect_ex, &addresses};
    DWORD n, flags = 0;
    for (int i = 0; i < 3; i++)
        CHECK(!WSAIoctl(s, SIO_GET_EXTENSION_FUNCTION_POINTER, &ids[i], sizeof(GUID), out[i], 8, &n, NULL, NULL) && n == 8);

    SOCKET a = WSASocketW(AF_INET, SOCK_STREAM, 0, NULL, 0, WSA_FLAG_OVERLAPPED);
    SOCKET c = WSASocketW(AF_INET, SOCK_STREAM, 0, NULL, 0, WSA_FLAG_OVERLAPPED);
    enum { ROOM = sizeof(struct sockaddr_in) + 16 };
    char first[32 + 2 * ROOM], buf[64];
    OVERLAPPED ao = {0}, co = {0}, ro = {0}, *done;
    ULONG_PTR key;
    CHECK(!accept_ex(s, a, first, 32, ROOM, ROOM, &n, &ao) && WSAGetLastError() == ERROR_IO_PENDING);
    struct sockaddr_in at = loopback(0);
    CHECK(!bind(c, (void *)&at, sizeof at) && CreateIoCompletionPort((HANDLE)c, port, 22, 0) == port);
    at = loopback(number);
    if (!connect_ex(c, (void *)&at, sizeof at, "first", 5, &n, &co)) CHECK(WSAGetLastError() == ERROR_IO_PENDING);
    int seen = 0;
    for (int i = 0; i < 2; i++) {
        CHECK(GetQueuedCompletionStatus(port, &n, &key, &done, 5000) && n == 5);
        CHECK(done == &ao ? key == 11 : done == &co && key == 22);
        seen |= done == &ao ? 1 : 2;
    }
    CHECK(seen == 3 && !memcmp(first, "first", 5));
    struct sockaddr *own, *other;
    int own_len, other_len;
    addresses(first, 32, ROOM, ROOM, &own, &own_len, &other, &other_len);
    CHECK(own_len == 16 && ntohs(((struct sockaddr_in *)own)->sin_port) == number);
    CHECK(other_len == 16 && ntohs(((struct sockaddr_in *)other)->sin_port) == port_of(c));
    CHECK(!setsockopt(a, SOL_SOCKET, SO_UPDATE_ACCEPT_CONTEXT, (void *)&s, sizeof s));

    // Data, with functions for files too
    CHECK(CreateIoCompletionPort((HANDLE)a, port, 33, 0) == port);
    CHECK(!ReadFile((HANDLE)a, buf, sizeof buf, NULL, &ro) && GetLastError() == ERROR_IO_PENDING);
    CHECK(!GetQueuedCompletionStatus(port, &n, &key, &done, 30) && !done && GetLastError() == WAIT_TIMEOUT);
    CHECK(send(c, "data", 4, 0) == 4);
    CHECK(GetQueuedCompletionStatus(port, &n, &key, &done, 5000) && n == 4 && key == 33 && done == &ro && !memcmp(buf, "data", 4));
    // One that is done at once is reported too, unless the program does not want that.
    WSABUF in = {sizeof buf, buf};
    CHECK(send(c, "xy", 2, 0) == 2);
    Sleep(20);
    CHECK(!WSARecv(a, &in, 1, &n, &flags, &ro, NULL) && n == 2);
    CHECK(GetQueuedCompletionStatus(port, &n, &key, &done, 0) && n == 2 && done == &ro);
    CHECK(SetFileCompletionNotificationModes((HANDLE)a, FILE_SKIP_COMPLETION_PORT_ON_SUCCESS));
    CHECK(send(c, "xyz", 3, 0) == 3);
    Sleep(20);
    CHECK(!WSARecv(a, &in, 1, &n, &flags, &ro, NULL) && n == 3);
    CHECK(!GetQueuedCompletionStatus(port, &n, &key, &done, 30) && !done);
    // Cancelled ones
    CHECK(WSARecv(a, &in, 1, NULL, &flags, &ro, NULL) == SOCKET_ERROR && WSAGetLastError() == WSA_IO_PENDING);
    CHECK(CancelIoEx((HANDLE)a, &ro) && !CancelIoEx((HANDLE)a, &ro) && GetLastError() == ERROR_NOT_FOUND);
    CHECK(!GetQueuedCompletionStatus(port, &n, &key, &done, 5000) && done == &ro && GetLastError() == ERROR_OPERATION_ABORTED);
    CHECK(WSARecv(a, &in, 1, NULL, &flags, &ro, NULL) == SOCKET_ERROR && !closesocket(a));
    CHECK(!GetQueuedCompletionStatus(port, &n, &key, &done, 5000) && done == &ro && GetLastError() == ERROR_OPERATION_ABORTED);
    closesocket(c), closesocket(s);

    // Functions that are called when it is done
    SOCKET p[2];
    CHECK(make_pair(p));
    OVERLAPPED o = {.hEvent = (HANDLE)77};
    CHECK(WSARecv(p[0], &in, 1, NULL, &flags, &o, routine) == SOCKET_ERROR && WSAGetLastError() == WSA_IO_PENDING);
    CHECK(SleepEx(20, TRUE) == 0 && send(p[1], "routine", 7, 0) == 7);
    CHECK(SleepEx(5000, TRUE) == WAIT_IO_COMPLETION && called == 1 && called_count == 7);
    closesocket(p[0]), closesocket(p[1]);
    return 0;
}

static int names(void) {
    struct addrinfo hints = {.ai_family = AF_INET, .ai_socktype = SOCK_STREAM, .ai_flags = AI_NUMERICHOST}, *list;
    CHECK(!getaddrinfo("127.0.0.1", "80", &hints, &list));
    struct sockaddr_in *at = (void *)list->ai_addr;
    CHECK(list->ai_family == AF_INET && list->ai_socktype == SOCK_STREAM && list->ai_addrlen == 16 && !list->ai_next);
    CHECK(at->sin_family == AF_INET && ntohs(at->sin_port) == 80 && at->sin_addr.s_addr == htonl(INADDR_LOOPBACK));
    freeaddrinfo(list);
    CHECK(getaddrinfo("not a number", NULL, &hints, &list) == WSAHOST_NOT_FOUND);
    struct addrinfoW *wide;
    CHECK(!GetAddrInfoW(L"localhost", NULL, NULL, &wide) && wide->ai_addrlen >= 16);
    FreeAddrInfoW(wide);
    CHECK(!getaddrinfo("::1", "443", NULL, &list) && list->ai_family == AF_INET6 && list->ai_addrlen == sizeof(struct sockaddr_in6));
    char text[80], port[8];
    CHECK(!getnameinfo(list->ai_addr, 28, text, 80, port, 8, NI_NUMERICHOST | NI_NUMERICSERV) && !strcmp(text, "::1") && !strcmp(port, "443"));
    DWORD len = 80;
    CHECK(!WSAAddressToStringA(list->ai_addr, 28, NULL, text, &len) && !strcmp(text, "[::1]:443") && len == 10);
    freeaddrinfo(list);
    struct hostent *h = gethostbyname("localhost");
    CHECK(h && h->h_addrtype == AF_INET && h->h_length == 4 && !strcmp(inet_ntoa(*(struct in_addr *)h->h_addr_list[0]), "127.0.0.1"));
    CHECK(h->h_aliases && !h->h_aliases[0]);
    CHECK(!gethostname(text, 80) && (h = gethostbyname(text)) && h->h_addr_list[0]);
    struct servent *service = getservbyname("https", "tcp");
    CHECK(service && ntohs(service->s_port) == 443 && !strcmp(service->s_proto, "tcp"));
    CHECK(getprotobyname("udp")->p_proto == IPPROTO_UDP);
    struct sockaddr_in6 six;
    int size = sizeof six;
    CHECK(!WSAStringToAddressA("[::1]:99", AF_INET6, NULL, (void *)&six, &size) && ntohs(six.sin6_port) == 99 && six.sin6_addr.s6_addr[15] == 1);

    ULONG room = 0;
    CHECK(GetAdaptersAddresses(AF_UNSPEC, 0, NULL, NULL, &room) == ERROR_BUFFER_OVERFLOW && room);
    IP_ADAPTER_ADDRESSES *all = malloc(room);
    CHECK(!GetAdaptersAddresses(AF_UNSPEC, 0, NULL, all, &room));
    int found = 0;
    for (IP_ADAPTER_ADDRESSES *a = all; a; a = a->Next) {
        CHECK(a->OperStatus == IfOperStatusUp && a->AdapterName[0] == '{' && a->FriendlyName[0]);
        for (IP_ADAPTER_UNICAST_ADDRESS *u = a->FirstUnicastAddress; u; u = u->Next) {
            at = (void *)u->Address.lpSockaddr;
            if (at->sin_family == AF_INET && at->sin_addr.s_addr == htonl(INADDR_LOOPBACK))
                found += a->IfType == IF_TYPE_SOFTWARE_LOOPBACK && u->OnLinkPrefixLength == 8;
        }
    }
    CHECK(found == 1);
    DWORD index = 0;
    CHECK(!GetBestInterface(htonl(INADDR_LOOPBACK), &index) && index);
    room = 0;
    CHECK(GetNetworkParams(NULL, &room) == ERROR_BUFFER_OVERFLOW && room >= sizeof(FIXED_INFO));
    return 0;
}

int main(void) {
    WSADATA data;
    CHECK(!WSAStartup(MAKEWORD(2, 2), &data) && data.wVersion == 0x202 && !strcmp(data.szSystemStatus, "Running"));
    CHECK(socket(AF_INET, SOCK_STREAM, IPPROTO_UDP) == INVALID_SOCKET && WSAGetLastError() == WSAEPROTONOSUPPORT);
    if (blocking() || closing() || large() || messages() || waiting() || events() || ports() || names()) return 1;
    CHECK(!WSACleanup());
    return 42;
}
