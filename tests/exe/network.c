#include <winsock2.h>
#include <iphlpapi.h>
#include <stdio.h>

#define CHECK(x) do { if (!(x)) { printf("FAIL line %d, error %lu\n", __LINE__, GetLastError()); return 1; } } while (0)

int main(void) {
    WSADATA data;
    CHECK(WSAStartup(MAKEWORD(2, 2), &data) == 0);
    OVERLAPPED change = {.hEvent = WSACreateEvent()};
    HANDLE handle = NULL;
    DWORD count;
    CHECK(change.hEvent && SetEvent(change.hEvent));
    CHECK(NotifyAddrChange(&handle, &change) == ERROR_IO_PENDING);
    CHECK(WSAGetLastError() == ERROR_IO_PENDING);
    CHECK(handle && handle != INVALID_HANDLE_VALUE);
    CHECK(WaitForSingleObject(change.hEvent, 0) == WAIT_TIMEOUT);
    CHECK(!GetOverlappedResult(handle, &change, &count, FALSE) && GetLastError() == ERROR_IO_INCOMPLETE);
    CHECK(NotifyAddrChange(&handle, &change) == ERROR_INVALID_PARAMETER);
    CHECK(CancelIPChangeNotify(&change));
    CHECK(!CancelIPChangeNotify(&change));
    CHECK(NotifyAddrChange(&handle, &change) == ERROR_IO_PENDING);
    CHECK(CancelIPChangeNotify(&change));
    CHECK(WSACloseEvent(change.hEvent));
    CHECK(WSACleanup() == 0);
    return 42;
}
