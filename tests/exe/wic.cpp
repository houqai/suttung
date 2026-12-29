#include <windows.h>
#include <wincodec.h>
#include <cstdio>

#define CHECK(x) do { if (!(x)) { printf("FAIL line %d: %s\n", __LINE__, #x); return 1; } } while (0)

// A bitmap file of 3 x 2 pixels. The rows go from the bottom to the top and are filled up to 12 bytes.
static const BYTE FILE_BYTES[] = {
    'B', 'M', 78, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0,
    40, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0, 1, 0, 24, 0, 0, 0, 0, 0, 24, 0, 0, 0, 0x12, 0x0b, 0, 0, 0x12, 0x0b, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0,
    255, 255, 255, 0, 0, 0, 128, 128, 128, 0, 0, 0,
    255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0,
};

int main() {
    CHECK(SUCCEEDED(CoInitialize(nullptr)));
    IWICImagingFactory *factory;
    CHECK(CoCreateInstance(CLSID_WICImagingFactory, nullptr, CLSCTX_INPROC_SERVER, IID_PPV_ARGS(&factory)) == S_OK);
    HANDLE file = CreateFileW(L"small.bmp", GENERIC_READ | GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS, 0, nullptr);
    DWORD written;
    CHECK(WriteFile(file, FILE_BYTES, sizeof FILE_BYTES, &written, nullptr) && CloseHandle(file));
    IWICBitmapDecoder *decoder;
    CHECK(factory->CreateDecoderFromFilename(L"small.bmp", nullptr, GENERIC_READ, WICDecodeMetadataCacheOnDemand, &decoder) == S_OK);
    GUID id;
    UINT count, width, height, len;
    CHECK(decoder->GetContainerFormat(&id) == S_OK && id == GUID_ContainerFormatBmp);
    CHECK(decoder->GetFrameCount(&count) == S_OK && count == 1);
    IWICBitmapDecoderInfo *info;
    WCHAR text[64];
    CHECK(decoder->GetDecoderInfo(&info) == S_OK && info->GetCLSID(&id) == S_OK && id == CLSID_WICBmpDecoder);
    CHECK(info->GetMimeTypes(0, nullptr, &len) == S_OK && len == 10);
    CHECK(info->GetMimeTypes(64, text, &len) == S_OK && !wcscmp(text, L"image/bmp"));
    CHECK(FAILED(info->GetMimeTypes(4, text, &len)));
    info->Release();
    IWICBitmapFrameDecode *frame;
    CHECK(FAILED(decoder->GetFrame(1, &frame)) && decoder->GetFrame(0, &frame) == S_OK);
    double x, y;
    CHECK(frame->GetSize(&width, &height) == S_OK && width == 3 && height == 2);
    CHECK(frame->GetResolution(&x, &y) == S_OK && x > 71 && x < 73);
    CHECK(frame->GetPixelFormat(&id) == S_OK && id == GUID_WICPixelFormat32bppBGR);

    // The function of the DLL calls the method of the object.
    auto size = (HRESULT (WINAPI *)(IWICBitmapSource *, UINT *, UINT *))(void *)
        GetProcAddress(LoadLibraryW(L"windowscodecs.dll"), "IWICBitmapSource_GetSize_Proxy");
    CHECK(size && size(frame, &height, &width) == S_OK && width == 2 && height == 3);

    IWICFormatConverter *converter;
    DWORD pixels[6];
    CHECK(factory->CreateFormatConverter(&converter) == S_OK);
    CHECK(FAILED(converter->GetSize(&width, &height)));
    CHECK(converter->Initialize(frame, GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, nullptr, 0,
                                WICBitmapPaletteTypeCustom) == S_OK);
    CHECK(converter->CopyPixels(nullptr, 12, 24, (BYTE *)pixels) == S_OK);
    CHECK(pixels[0] == 0xff0000ff && pixels[1] == 0xff00ff00 && pixels[2] == 0xffff0000);
    CHECK(pixels[3] == 0xffffffff && pixels[4] == 0xff000000);
    WICRect part = { 1, 0, 1, 2 };
    CHECK(converter->CopyPixels(&part, 4, 8, (BYTE *)pixels) == S_OK && pixels[0] == 0xff00ff00 && pixels[1] == 0xff000000);
    CHECK(FAILED(converter->CopyPixels(&part, 4, 7, (BYTE *)pixels)));
    part.X = 3;
    CHECK(FAILED(converter->CopyPixels(&part, 4, 8, (BYTE *)pixels)));

    // Opacity goes into the colours and out of them again.
    DWORD half[2] = { 0x80ff8000, 0x00000000 };
    IWICBitmap *bitmap, *copy;
    CHECK(factory->CreateBitmapFromMemory(2, 1, GUID_WICPixelFormat32bppBGRA, 8, 8, (BYTE *)half, &bitmap) == S_OK);
    IWICBitmapSource *multiplied;
    CHECK(WICConvertBitmapSource(GUID_WICPixelFormat32bppPBGRA, bitmap, &multiplied) == S_OK);
    CHECK(multiplied->CopyPixels(nullptr, 8, 8, (BYTE *)pixels) == S_OK && pixels[0] == 0x80804000 && !pixels[1]);
    multiplied->Release();
    IWICBitmapLock *lock;
    BYTE *data;
    CHECK(bitmap->Lock(nullptr, WICBitmapLockWrite, &lock) == S_OK && lock->GetDataPointer(&len, &data) == S_OK && len == 8);
    *(DWORD *)data = 0xff010203;
    lock->Release();
    IWICBitmapFlipRotator *turned;
    CHECK(factory->CreateBitmapFlipRotator(&turned) == S_OK && turned->Initialize(bitmap, WICBitmapTransformRotate90) == S_OK);
    CHECK(turned->GetSize(&width, &height) == S_OK && width == 1 && height == 2);
    CHECK(turned->CopyPixels(nullptr, 4, 8, (BYTE *)pixels) == S_OK && pixels[0] == 0xff010203 && !pixels[1]);
    turned->Release();
    CHECK(factory->CreateBitmapFromSource(converter, WICBitmapCacheOnLoad, &copy) == S_OK);
    IWICBitmapScaler *scaler;
    CHECK(factory->CreateBitmapScaler(&scaler) == S_OK);
    CHECK(scaler->Initialize(copy, 6, 4, WICBitmapInterpolationModeNearestNeighbor) == S_OK);
    CHECK(scaler->GetSize(&width, &height) == S_OK && width == 6 && height == 4);
    scaler->Release();
    copy->Release();
    bitmap->Release();
    converter->Release();
    frame->Release();
    decoder->Release();

    CHECK(FAILED(factory->CreateDecoderFromFilename(L"missing.png", nullptr, GENERIC_READ, WICDecodeMetadataCacheOnDemand, &decoder)));
    CHECK(!decoder);
    factory->Release();
    CoUninitialize();
    puts("done");
    return 42;
}
