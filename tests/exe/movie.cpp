// Media Foundation: plays a movie of one second, a red picture with a tone.
#include <windows.h>
#include <initguid.h>
#include <mfapi.h>
#include <mfidl.h>
#include <mfreadwrite.h>
#include <mferror.h>
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

// The header of mingw only has it for older versions of Windows.
extern "C" HRESULT WINAPI MFCreateMFByteStreamOnStream(IStream *stream, IMFByteStream **out);

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("%s:%d: %s\n", __func__, __LINE__, #x)))

/// Counting is not needed, since the objects live as long as the program.
#define UNKNOWN(ID, TYPE) \
    ULONG STDMETHODCALLTYPE AddRef() override { return 2; } \
    ULONG STDMETHODCALLTYPE Release() override { return 1; } \
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID id, void **out) override { \
        bool known = id == ID || id == IID_IUnknown; \
        *out = known ? static_cast<TYPE *>(this) : nullptr; \
        return known ? S_OK : E_NOINTERFACE; \
    }
#define NOT_USED(name, ...) HRESULT STDMETHODCALLTYPE name(__VA_ARGS__) override { return E_NOTIMPL; }

struct Bytes final : IStream {
    std::vector<char> data;
    size_t place = 0;
    UNKNOWN(IID_IStream, IStream)
    STDMETHODIMP Read(void *out, ULONG len, ULONG *done) override {
        ULONG n = (ULONG)std::min<size_t>(len, data.size() - place);
        memcpy(out, data.data() + place, n), place += n;
        if (done) *done = n;
        return n == len ? S_OK : S_FALSE;
    }
    STDMETHODIMP Seek(LARGE_INTEGER by, DWORD from, ULARGE_INTEGER *at) override {
        place = (size_t)(by.QuadPart + (from == STREAM_SEEK_CUR ? place : from == STREAM_SEEK_END ? data.size() : 0));
        if (at) at->QuadPart = place;
        return S_OK;
    }
    STDMETHODIMP Write(const void *, ULONG, ULONG *) override { return E_NOTIMPL; }
    STDMETHODIMP SetSize(ULARGE_INTEGER) override { return E_NOTIMPL; }
    STDMETHODIMP CopyTo(IStream *, ULARGE_INTEGER, ULARGE_INTEGER *, ULARGE_INTEGER *) override { return E_NOTIMPL; }
    STDMETHODIMP Commit(DWORD) override { return E_NOTIMPL; }
    STDMETHODIMP Revert() override { return E_NOTIMPL; }
    STDMETHODIMP LockRegion(ULARGE_INTEGER, ULARGE_INTEGER, DWORD) override { return E_NOTIMPL; }
    STDMETHODIMP UnlockRegion(ULARGE_INTEGER, ULARGE_INTEGER, DWORD) override { return E_NOTIMPL; }
    STDMETHODIMP Stat(STATSTG *, DWORD) override { return E_NOTIMPL; }
    STDMETHODIMP Clone(IStream **) override { return E_NOTIMPL; }
};
struct Stream final : IMFByteStream {
    std::vector<BYTE> data;
    QWORD at = 0;
    UNKNOWN(IID_IMFByteStream, IMFByteStream)
    HRESULT STDMETHODCALLTYPE GetCapabilities(DWORD *out) override { return *out = 1 | 4, S_OK; }
    HRESULT STDMETHODCALLTYPE GetLength(QWORD *out) override { return *out = data.size(), S_OK; }
    HRESULT STDMETHODCALLTYPE GetCurrentPosition(QWORD *out) override { return *out = at, S_OK; }
    HRESULT STDMETHODCALLTYPE SetCurrentPosition(QWORD to) override { return at = to, S_OK; }
    HRESULT STDMETHODCALLTYPE IsEndOfStream(BOOL *out) override { return *out = at >= data.size(), S_OK; }
    HRESULT STDMETHODCALLTYPE Read(BYTE *out, ULONG n, ULONG *done) override {
        n = (ULONG)std::min<QWORD>({n, 5000, data.size() - at}); // less than what was asked for
        memcpy(out, data.data() + at, n);
        at += n, *done = n;
        return S_OK;
    }
    NOT_USED(SetLength, QWORD)
    NOT_USED(BeginRead, BYTE *, ULONG, IMFAsyncCallback *, IUnknown *)
    NOT_USED(EndRead, IMFAsyncResult *, ULONG *)
    NOT_USED(Write, const BYTE *, ULONG, ULONG *)
    NOT_USED(BeginWrite, const BYTE *, ULONG, IMFAsyncCallback *, IUnknown *)
    NOT_USED(EndWrite, IMFAsyncResult *, ULONG *)
    NOT_USED(Seek, MFBYTESTREAM_SEEK_ORIGIN, LONGLONG, DWORD, QWORD *)
    NOT_USED(Flush)
    NOT_USED(Close)
};

struct Grabber final : IMFSampleGrabberSinkCallback {
    CRITICAL_SECTION lock;
    int samples = 0, starts = 0, pauses = 0, shutdowns = 0, crossings = 0;
    size_t bytes = 0;
    LONGLONG first = -1, last = -1;
    std::vector<BYTE> data;
    Grabber() { InitializeCriticalSection(&lock); }
    UNKNOWN(IID_IMFSampleGrabberSinkCallback, IMFSampleGrabberSinkCallback)
    HRESULT STDMETHODCALLTYPE OnClockStart(MFTIME, LONGLONG) override { return starts++, S_OK; }
    HRESULT STDMETHODCALLTYPE OnClockStop(MFTIME) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnClockPause(MFTIME) override { return pauses++, S_OK; }
    HRESULT STDMETHODCALLTYPE OnClockRestart(MFTIME) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnClockSetRate(MFTIME, float) override { return S_OK; }
    HRESULT STDMETHODCALLTYPE OnSetPresentationClock(IMFPresentationClock *clock) override { return clock ? S_OK : E_POINTER; }
    HRESULT STDMETHODCALLTYPE OnShutdown() override { return shutdowns++, S_OK; }
    HRESULT STDMETHODCALLTYPE OnProcessSample(REFGUID, DWORD, LONGLONG time, LONGLONG, const BYTE *p, DWORD n) override {
        EnterCriticalSection(&lock);
        if (first < 0) first = time;
        last = time, samples++, bytes += n;
        data.assign(p, p + n);
        const short *sound = (const short *)p;
        for (DWORD i = 2; i < n / 2; i += 2) crossings += sound[i - 2] < 0 && sound[i] >= 0;
        LeaveCriticalSection(&lock);
        return S_OK;
    }
    void reset() { samples = crossings = 0, bytes = 0, first = last = -1; }
};

/// Collects the events of the session.
struct Listener final : IMFAsyncCallback {
    IMFMediaSession *session = nullptr;
    HANDLE arrived = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    CRITICAL_SECTION lock;
    std::vector<MediaEventType> seen;
    Listener() { InitializeCriticalSection(&lock); }
    UNKNOWN(IID_IMFAsyncCallback, IMFAsyncCallback)
    NOT_USED(GetParameters, DWORD *, DWORD *)
    HRESULT STDMETHODCALLTYPE Invoke(IMFAsyncResult *result) override {
        IMFMediaEvent *event;
        MediaEventType type;
        if (session->EndGetEvent(result, &event) != S_OK) return S_OK;
        event->GetType(&type);
        UINT32 status = 0;
        event->GetUINT32(MF_EVENT_TOPOLOGY_STATUS, &status);
        event->Release();
        // Only two states of the topology are of interest.
        if (type != MESessionTopologyStatus || status == MF_TOPOSTATUS_READY) {
            EnterCriticalSection(&lock);
            seen.push_back(type);
            LeaveCriticalSection(&lock);
            SetEvent(arrived);
        }
        session->BeginGetEvent(this, nullptr);
        return S_OK;
    }
    /// Waits for an event and forgets it together with all before it.
    bool wait(MediaEventType wanted) {
        for (;;) {
            EnterCriticalSection(&lock);
            for (size_t i = 0; i < seen.size(); i++) {
                if (seen[i] != wanted) continue;
                seen.erase(seen.begin(), seen.begin() + i + 1);
                LeaveCriticalSection(&lock);
                return true;
            }
            LeaveCriticalSection(&lock);
            if (WaitForSingleObject(arrived, 10000) != WAIT_OBJECT_0) return false;
        }
    }
};

static void attributes() {
    IMFAttributes *a, *b;
    CHECK(MFCreateAttributes(&a, 1) == S_OK && MFCreateAttributes(&b, 1) == S_OK);
    UINT32 n = 0, len = 0;
    WCHAR text[8];
    CHECK(a->GetUINT32(MF_MT_SUBTYPE, &n) == MF_E_ATTRIBUTENOTFOUND);
    CHECK(a->SetUINT32(MF_MT_SUBTYPE, 7) == S_OK && a->GetUINT32(MF_MT_SUBTYPE, &n) == S_OK && n == 7);
    CHECK(a->SetString(MF_MT_SUBTYPE, L"seven") == S_OK && a->GetUINT32(MF_MT_SUBTYPE, &n) == MF_E_INVALIDTYPE);
    CHECK(a->GetString(MF_MT_SUBTYPE, text, 5, &len) == E_NOT_SUFFICIENT_BUFFER && len == 5);
    CHECK(a->GetString(MF_MT_SUBTYPE, text, 6, &len) == S_OK && !wcscmp(text, L"seven"));
    CHECK(a->SetBlob(MF_MT_MAJOR_TYPE, (const UINT8 *)"abc", 3) == S_OK && a->SetUnknown(MF_MT_FRAME_SIZE, b) == S_OK);
    CHECK(b->SetGUID(MF_MT_SUBTYPE, IID_IUnknown) == S_OK && a->CopyAllItems(b) == S_OK);
    CHECK(b->GetCount(&n) == S_OK && n == 3);
    PROPVARIANT v;
    CHECK(b->GetItem(MF_MT_MAJOR_TYPE, &v) == S_OK && v.vt == (VT_VECTOR | VT_UI1) && v.caub.cElems == 3 && !memcmp(v.caub.pElems, "abc", 3));
    PropVariantClear(&v);
    CHECK(b->DeleteAllItems() == S_OK && b->GetCount(&n) == S_OK && n == 0);
    a->Release(), b->Release();
}

static bool near_to(int value, int wanted, int tolerance) { return abs(value - wanted) <= tolerance; }

static void play(IMFMediaSource *source) {
    Grabber video, audio;
    Listener listener;
    IMFMediaSession *session;
    IMFTopology *topology;
    IMFPresentationDescriptor *movie;
    DWORD count = 0;
    UINT64 duration = 0;
    CHECK(source->CreatePresentationDescriptor(&movie) == S_OK && movie->GetStreamDescriptorCount(&count) == S_OK && count == 2);
    CHECK(movie->GetUINT64(MF_PD_DURATION, &duration) == S_OK && near_to((int)duration, 10000000, 500000));
    CHECK(MFCreateMediaSession(nullptr, &session) == S_OK && MFCreateTopology(&topology) == S_OK);
    listener.session = session;
    CHECK(session->BeginGetEvent(&listener, nullptr) == S_OK);
    CHECK(session->BeginGetEvent(&listener, nullptr) == MF_E_MULTIPLE_SUBSCRIBERS);

    for (DWORD i = 0; i < count; i++) {
        IMFStreamDescriptor *stream;
        IMFMediaTypeHandler *handler;
        IMFMediaType *type, *wanted;
        IMFActivate *sink;
        IMFTopologyNode *from, *to;
        BOOL selected;
        GUID major, subtype;
        CHECK(movie->GetStreamDescriptorByIndex(i, &selected, &stream) == S_OK && selected);
        CHECK(stream->GetMediaTypeHandler(&handler) == S_OK && handler->GetMajorType(&major) == S_OK);
        CHECK(handler->GetMediaTypeByIndex(0, &type) == S_OK && type->GetGUID(MF_MT_SUBTYPE, &subtype) == S_OK);
        MFCreateMediaType(&wanted);
        wanted->SetGUID(MF_MT_MAJOR_TYPE, major);
        bool is_video = major == MFMediaType_Video;
        if (is_video) {
            UINT64 size = 0;
            CHECK(subtype == MFVideoFormat_H264 && type->GetUINT64(MF_MT_FRAME_SIZE, &size) == S_OK && size == (64ull << 32 | 48));
            wanted->SetGUID(MF_MT_SUBTYPE, MFVideoFormat_NV12);
        } else {
            UINT32 rate = 0;
            CHECK(subtype == MFAudioFormat_AAC && type->GetUINT32(MF_MT_AUDIO_SAMPLES_PER_SECOND, &rate) == S_OK && rate == 48000);
            wanted->SetGUID(MF_MT_SUBTYPE, MFAudioFormat_PCM);
            wanted->SetUINT32(MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
        }
        CHECK(MFCreateSampleGrabberSinkActivate(wanted, is_video ? &video : &audio, &sink) == S_OK);
        CHECK(MFCreateTopologyNode(MF_TOPOLOGY_SOURCESTREAM_NODE, &from) == S_OK && MFCreateTopologyNode(MF_TOPOLOGY_OUTPUT_NODE, &to) == S_OK);
        from->SetUnknown(MF_TOPONODE_SOURCE, source);
        from->SetUnknown(MF_TOPONODE_PRESENTATION_DESCRIPTOR, movie);
        from->SetUnknown(MF_TOPONODE_STREAM_DESCRIPTOR, stream);
        CHECK(to->SetObject(sink) == S_OK && topology->AddNode(from) == S_OK && topology->AddNode(to) == S_OK);
        CHECK(from->ConnectOutput(0, to, 0) == S_OK);
        IUnknown *all[] = {stream, handler, type, wanted, sink, from, to};
        for (auto *x : all) x->Release();
    }
    CHECK(session->SetTopology(0, topology) == S_OK);
    CHECK(listener.wait(MESessionTopologySet) && listener.wait(MESessionTopologyStatus));

    // All of it, in about its own time.
    PROPVARIANT start = {};
    DWORD began = GetTickCount();
    CHECK(session->Start(&GUID_NULL, &start) == S_OK);
    CHECK(listener.wait(MESessionStarted) && listener.wait(MESessionEnded));
    DWORD took = GetTickCount() - began;
    CHECK(took > 900 && took < 8000);
    CHECK(video.samples == 10 && video.first == 0 && near_to((int)video.last, 9000000, 10));
    CHECK(video.data.size() == 64 * 48 * 3 / 2 && near_to(video.data[0], 81, 25));
    CHECK(video.data.size() > 3073 && near_to(video.data[3072], 95, 15) && video.data[3073] > 220);
    CHECK(near_to((int)audio.bytes, 48000 * 4, 10000) && near_to(audio.crossings, 440, 40));

    // The second half, with a pause.
    video.reset(), audio.reset();
    start.vt = VT_I8, start.hVal.QuadPart = 5000000;
    CHECK(session->Start(&GUID_NULL, &start) == S_OK && listener.wait(MESessionStarted));
    CHECK(session->Pause() == S_OK && listener.wait(MESessionPaused) && video.pauses == 1);
    IMFClock *clock;
    IMFPresentationClock *time;
    MFTIME one = 0, two = 0;
    CHECK(session->GetClock(&clock) == S_OK && clock->QueryInterface(IID_IMFPresentationClock, (void **)&time) == S_OK);
    CHECK(time->GetTime(&one) == S_OK && one >= 5000000);
    Sleep(150);
    CHECK(time->GetTime(&two) == S_OK && one == two);
    IMFRateControl *rate;
    float speed = 0;
    CHECK(MFGetService(session, MF_RATE_CONTROL_SERVICE, IID_IMFRateControl, (void **)&rate) == S_OK);
    CHECK(rate->SetRate(FALSE, 2) == S_OK && listener.wait(MESessionRateChanged) && rate->GetRate(nullptr, &speed) == S_OK && speed == 2);
    CHECK(rate->SetRate(FALSE, -1) != S_OK);
    start.vt = VT_EMPTY;
    CHECK(session->Start(&GUID_NULL, &start) == S_OK && listener.wait(MESessionStarted) && listener.wait(MESessionEnded));
    CHECK(video.samples == 5 && video.first == 5000000);

    CHECK(session->Close() == S_OK && listener.wait(MESessionClosed));
    CHECK(session->Shutdown() == S_OK && video.shutdowns == 1);
    CHECK(source->Shutdown() == S_OK && source->CreatePresentationDescriptor(&movie) == MF_E_SHUTDOWN);
    IUnknown *all[] = {rate, time, clock, topology};
    for (auto *x : all) x->Release();
    // The listener may just be asking for another event, so nothing that it uses may go away.
    Sleep(100);
    session->Release();
}

/// Gets the samples of a source reader.
struct Receiver final : IMFSourceReaderCallback {
    HANDLE arrived = CreateEventW(nullptr, FALSE, FALSE, nullptr), flushed = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    LONGLONG time = -1;
    DWORD bytes = 0, flags = 0;
    UNKNOWN(IID_IMFSourceReaderCallback, IMFSourceReaderCallback)
    HRESULT STDMETHODCALLTYPE OnReadSample(HRESULT status, DWORD, DWORD f, LONGLONG t, IMFSample *sample) override {
        CHECK(status == S_OK);
        time = t, flags = f, bytes = 0;
        if (sample) sample->GetTotalLength(&bytes);
        SetEvent(arrived);
        return S_OK;
    }
    HRESULT STDMETHODCALLTYPE OnFlush(DWORD) override { return SetEvent(flushed), S_OK; }
    HRESULT STDMETHODCALLTYPE OnEvent(DWORD, IMFMediaEvent *) override { return S_OK; }
};

static void choose(IMFSourceReader *reader, DWORD stream, GUID major, GUID subtype) {
    IMFMediaType *type;
    MFCreateMediaType(&type);
    type->SetGUID(MF_MT_MAJOR_TYPE, major), type->SetGUID(MF_MT_SUBTYPE, subtype);
    CHECK(reader->SetCurrentMediaType(stream, nullptr, type) == S_OK);
    type->Release();
}

static void read_samples(const wchar_t *path) {
    const DWORD VIDEO = MF_SOURCE_READER_FIRST_VIDEO_STREAM, AUDIO = MF_SOURCE_READER_FIRST_AUDIO_STREAM;
    IMFSourceReader *reader;
    IMFMediaType *type;
    PROPVARIANT value = {};
    CHECK(MFCreateSourceReaderFromURL(path, nullptr, &reader) == S_OK);
    CHECK(reader->GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE, MF_PD_DURATION, &value) == S_OK && near_to((int)value.uhVal.QuadPart, 10000000, 500000));
    GUID subtype;
    CHECK(reader->GetNativeMediaType(VIDEO, 0, &type) == S_OK && type->GetGUID(MF_MT_SUBTYPE, &subtype) == S_OK && subtype == MFVideoFormat_H264);
    type->Release();
    CHECK(reader->GetNativeMediaType(VIDEO, 1, &type) == MF_E_NO_MORE_TYPES && reader->GetNativeMediaType(7, 0, &type) == MF_E_INVALIDSTREAMNUMBER);
    choose(reader, VIDEO, MFMediaType_Video, MFVideoFormat_RGB32), choose(reader, AUDIO, MFMediaType_Audio, MFAudioFormat_Float);
    UINT32 stride = 0, block = 0;
    CHECK(reader->GetCurrentMediaType(VIDEO, &type) == S_OK && type->GetUINT32(MF_MT_DEFAULT_STRIDE, &stride) == S_OK && stride == 256);
    type->Release();
    CHECK(reader->GetCurrentMediaType(AUDIO, &type) == S_OK && type->GetUINT32(MF_MT_AUDIO_BLOCK_ALIGNMENT, &block) == S_OK && block % 4 == 0);
    type->Release();

    int pictures = 0;
    DWORD stream, flags = 0;
    LONGLONG time, last = -1;
    IMFSample *sample;
    while (reader->ReadSample(VIDEO, 0, &stream, &flags, &time, &sample) == S_OK && sample) {
        IMFMediaBuffer *buffer;
        BYTE *data;
        DWORD len;
        CHECK(time > last && sample->ConvertToContiguousBuffer(&buffer) == S_OK && buffer->Lock(&data, nullptr, &len) == S_OK);
        CHECK(len == 64 * 48 * 4 && data[2] > 200 && data[0] < 60); // red
        buffer->Unlock(), buffer->Release(), sample->Release();
        last = time, pictures++;
    }
    CHECK(pictures == 10 && flags & MF_SOURCE_READERF_ENDOFSTREAM);
    value.vt = VT_I8, value.hVal.QuadPart = 5000000;
    CHECK(reader->SetCurrentPosition(GUID_NULL, value) == S_OK);
    CHECK(reader->ReadSample(VIDEO, 0, nullptr, &flags, &time, &sample) == S_OK && sample && time == 5000000);
    sample->Release();
    CHECK(reader->SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS, FALSE) == S_OK);
    CHECK(reader->ReadSample(VIDEO, 0, nullptr, &flags, &time, &sample) == MF_E_INVALIDREQUEST);
    reader->Release();

    // With a callback, from a stream on a file
    static Receiver receiver;
    IMFAttributes *options;
    IMFByteStream *file;
    CHECK(MFCreateAttributes(&options, 1) == S_OK && options->SetUnknown(MF_SOURCE_READER_ASYNC_CALLBACK, &receiver) == S_OK);
    CHECK(MFCreateFile(MF_ACCESSMODE_READ, MF_OPENMODE_FAIL_IF_NOT_EXIST, MF_FILEFLAGS_NONE, path, &file) == S_OK);
    CHECK(MFCreateSourceReaderFromByteStream(file, options, &reader) == S_OK);
    file->Release(), options->Release();
    choose(reader, VIDEO, MFMediaType_Video, MFVideoFormat_NV12);
    CHECK(reader->ReadSample(VIDEO, 0, nullptr, &flags, nullptr, nullptr) == E_INVALIDARG);
    for (int i = 0; i < 3; i++) {
        CHECK(reader->ReadSample(VIDEO, 0, nullptr, nullptr, nullptr, nullptr) == S_OK);
        CHECK(WaitForSingleObject(receiver.arrived, 10000) == WAIT_OBJECT_0 && receiver.time == i * 1000000 && receiver.bytes == 64 * 48 * 3 / 2);
    }
    CHECK(reader->Flush(VIDEO) == S_OK && WaitForSingleObject(receiver.flushed, 10000) == WAIT_OBJECT_0);
    reader->Release();

    // From an IStream of the program
    static Bytes bytes;
    FILE *whole = _wfopen(path, L"rb");
    for (int c; (c = fgetc(whole)) != EOF;) bytes.data.push_back((char)c);
    fclose(whole);
    QWORD len, at;
    char start[4];
    ULONG n;
    BOOL is_over;
    CHECK(MFCreateMFByteStreamOnStream(&bytes, &file) == S_OK && file->GetLength(&len) == S_OK && len == bytes.data.size());
    CHECK(file->SetCurrentPosition(len - 2) == S_OK && file->Read((BYTE *)start, 4, &n) == S_OK && n == 2);
    CHECK(file->IsEndOfStream(&is_over) == S_OK && is_over && file->Seek(msoBegin, 4, 0, &at) == S_OK && at == 4);
    CHECK(file->Read((BYTE *)start, 4, &n) == S_OK && n == 4 && !memcmp(start, &bytes.data[4], 4));
    CHECK(MFCreateSourceReaderFromByteStream(file, nullptr, &reader) == S_OK);
    file->Release();
    choose(reader, VIDEO, MFMediaType_Video, MFVideoFormat_NV12);
    CHECK(reader->ReadSample(VIDEO, 0, nullptr, &flags, &time, &sample) == S_OK && sample && !time);
    sample->Release(), reader->Release();
    UINT32 a, b;
    CHECK(MFAverageTimePerFrameToFrameRate(333667, &a, &b) == S_OK && a == 30000 && b == 1001);
}

int wmain(int argc, wchar_t **argv) {
    CHECK(argc == 2);
    CHECK(MFStartup(MF_VERSION, MFSTARTUP_FULL) == S_OK);
    attributes();
    IMFSourceResolver *resolver;
    IUnknown *found = nullptr;
    IMFMediaSource *source;
    MF_OBJECT_TYPE type = MF_OBJECT_INVALID;
    CHECK(MFCreateSourceResolver(&resolver) == S_OK);
    CHECK(resolver->CreateObjectFromURL(L"file://nothing.mp4", MF_RESOLUTION_MEDIASOURCE, nullptr, &type, &found) != S_OK && !found);

    std::wstring url = std::wstring(L"file://") + argv[1];
    CHECK(resolver->CreateObjectFromURL(url.c_str(), MF_RESOLUTION_MEDIASOURCE, nullptr, &type, &found) == S_OK);
    CHECK(type == MF_OBJECT_MEDIASOURCE && found->QueryInterface(IID_IMFMediaSource, (void **)&source) == S_OK);
    play(source);
    source->Release(), found->Release();

    read_samples(argv[1]);

    // The same from memory.
    Stream stream;
    FILE *file = _wfopen(argv[1], L"rb");
    for (int c; (c = getc(file)) != EOF;) stream.data.push_back((BYTE)c);
    fclose(file);
    CHECK(resolver->CreateObjectFromByteStream(&stream, L"other.mp4", MF_RESOLUTION_MEDIASOURCE, nullptr, &type, &found) == S_OK);
    CHECK(found->QueryInterface(IID_IMFMediaSource, (void **)&source) == S_OK);
    play(source);
    source->Release(), found->Release(), resolver->Release();
    CHECK(MFShutdown() == S_OK);
    puts(failures ? "failed" : "done");
    return failures ? 1 : 42;
}
