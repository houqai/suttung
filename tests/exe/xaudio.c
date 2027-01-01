// XAudio2 comes from the installer of DirectX. A DLL of our own stands in for it here.
#include <windows.h>
#include <initguid.h>
#include <objbase.h>

DEFINE_GUID(CLSID_XAudio2, 0x5a508685, 0xa254, 0x4fba, 0x9b, 0x82, 0x9a, 0x24, 0xb0, 0x03, 0x06, 0xaf);

#ifdef LIBRARY
typedef struct Object { void **table; } Object;

static ULONG WINAPI count(Object *this) {
    return 1;
}
// The real one cuts off the upper bits of addresses in its heap.
static HRESULT WINAPI create(Object *this, IUnknown *outer, REFIID id, void **out) {
    HANDLE heap = HeapCreate(HEAP_NO_SERIALIZE, 0, 0);
    char *small = HeapAlloc(heap, HEAP_ZERO_MEMORY, 100), *large = HeapAlloc(heap, 0, 3 << 20);
    if (!small || !large || (ULONG_PTR)small >> 43 || (ULONG_PTR)large >> 43 || small[99]) return E_OUTOFMEMORY;
    large[(3 << 20) - 1] = 1;
    if (HeapSize(heap, 0, small) != 100 || !HeapFree(heap, 0, large) || !HeapDestroy(heap)) return E_FAIL;
    *out = this;
    return S_OK;
}
static void *methods[] = {NULL, count, count, create, NULL};
static Object factory = {methods};

int memcmp(const void *a, const void *b, size_t n) {
    const unsigned char *p = a, *q = b;
    for (; n; n--, p++, q++) if (*p != *q) return *p - *q;
    return 0;
}
HRESULT WINAPI DllGetClassObject(REFCLSID class, REFIID id, void **out) {
    if (!IsEqualGUID(class, &CLSID_XAudio2) || !IsEqualGUID(id, &IID_IClassFactory)) return CLASS_E_CLASSNOTAVAILABLE;
    *out = &factory;
    return S_OK;
}
#else
int main(void) {
    void *object = NULL;
    HRESULT result = CoInitializeEx(NULL, COINIT_MULTITHREADED);
    if (FAILED(result)) return 1;
    result = CoCreateInstance(&CLSID_XAudio2, NULL, CLSCTX_INPROC_SERVER, &IID_IUnknown, &object);
    if (result != S_OK || !object) return 2;
    return GetModuleHandleA("XAudio2_7.dll") ? 42 : 3;
}
#endif
