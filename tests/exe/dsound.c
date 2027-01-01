// Plays silence with DirectSound and looks at positions, events and states.
#define COBJMACROS
#include "old3d.h"
#include <mmreg.h>
#include <dsound.h>
#include <dmusici.h>

static int devices;
static BOOL CALLBACK count(GUID* id, LPCSTR name, LPCSTR module, void* argument) {
    CHECK(name[0] && module && argument == &devices);
    CHECK((id == 0) == (devices == 0));
    devices++;
    return 1;
}
static const GUID listener_id = {0x279AFA84, 0x4981, 0x11CE, {0xA5, 0x21, 0x00, 0x20, 0xAF, 0x0B, 0xE5, 0x60}};
static const GUID source_id = {0x279AFA86, 0x4981, 0x11CE, {0xA5, 0x21, 0x00, 0x20, 0xAF, 0x0B, 0xE5, 0x60}};
static const GUID notify_id = {0xB0210783, 0x89cd, 0x11d0, {0xAF, 0x08, 0x00, 0xA0, 0xC9, 0x25, 0xCD, 0x16}};
static const GUID buffer8_id = {0x6825A449, 0x7524, 0x4D82, {0x92, 0x0F, 0x50, 0xE3, 0x6A, 0xB3, 0xAB, 0x1E}};

// A file in memory goes through DirectMusic.
static void music(void) {
    static struct { char riff[4]; DWORD len; char wave[8]; DWORD format_len; WORD format[8]; char data[4]; DWORD bytes; short samples[2205]; } file = {
        "RIFF", sizeof file - 8, "WAVEfmt ", 16, {1, 1, 22050, 0, 44100, 0, 2, 16}, "data", 4410};
    IDirectMusicPerformance8* p; IDirectMusicLoader8* loader; IDirectMusicSegment8* s; IDirectMusicAudioPath* path;
    IDirectMusicSegmentState* state; IDirectMusic* m = 0; IDirectSound* sound = 0; IDirectSoundBuffer* buffer; DMUS_OBJECTDESC d = {sizeof d}; MUSIC_TIME length; LONG volume;
    OK(CoInitialize(0)); OK(CoCreateInstance(&CLSID_DirectMusicPerformance, 0, CLSCTX_INPROC, &IID_IDirectMusicPerformance8, (void**)&p));
    OK(CoCreateInstance(&CLSID_DirectMusicLoader, 0, CLSCTX_INPROC, &IID_IDirectMusicLoader8, (void**)&loader));
    OK(IDirectMusicPerformance8_InitAudio(p, &m, &sound, 0, DMUS_APATH_SHARED_STEREOPLUSREVERB, 64, DMUS_AUDIOF_ALL, 0)); CHECK(m && sound);
    d.dwValidData = DMUS_OBJ_CLASS | DMUS_OBJ_MEMORY; d.guidClass = CLSID_DirectMusicSegment; d.llMemLength = sizeof file; d.pbMemData = (BYTE*)&file;
    OK(IDirectMusicLoader8_GetObject(loader, &d, &IID_IDirectMusicSegment8, (void**)&s)); OK(IDirectMusicSegment8_Download(s, (IUnknown*)p));
    OK(IDirectMusicSegment8_GetLength(s, &length)); CHECK(length == 154); OK(IDirectMusicSegment8_SetRepeats(s, 1));
    OK(IDirectMusicPerformance8_CreateStandardAudioPath(p, DMUS_APATH_DYNAMIC_3D, 64, 1, &path)); OK(IDirectMusicAudioPath_SetVolume(path, -300, 0));
    OK(IDirectMusicAudioPath_GetObjectInPath(path, 0, DMUS_PATH_BUFFER, 0, &GUID_NULL, 0, &IID_IDirectSoundBuffer, (void**)&buffer)); OK(IDirectSoundBuffer_GetVolume(buffer, &volume)); CHECK(volume == -300);
    OK(IDirectMusicPerformance8_PlaySegmentEx(p, (IUnknown*)s, 0, 0, DMUS_SEGF_SECONDARY, 0, &state, 0, (IUnknown*)path));
    CHECK(IDirectMusicPerformance8_IsPlaying(p, (void*)s, 0) == S_OK);
    for (int i = 0; i < 300 && IDirectMusicPerformance8_IsPlaying(p, 0, state) == S_OK; i++) Sleep(10);
    CHECK(IDirectMusicPerformance8_IsPlaying(p, (void*)s, 0) == S_FALSE);
    OK(IDirectMusicPerformance8_PlaySegment(p, (void*)s, 0, 0, 0)); OK(IDirectMusicPerformance8_Stop(p, 0, 0, 0, 0)); CHECK(IDirectMusicPerformance8_IsPlaying(p, (void*)s, 0) == S_FALSE);
    OK(IDirectMusicPerformance8_CloseDown(p)); IDirectSoundBuffer_Release(buffer); IDirectMusicAudioPath_Release(path); IDirectMusicSegmentState_Release(state);
    CHECK(IDirectMusicSegment8_Release(s) == 0 && IDirectMusicLoader8_Release(loader) == 0 && IDirectMusicPerformance8_Release(p) == 0);
}
static void run(void) {
    music();
    HMODULE m = LoadLibraryA("dsound.dll");
    HRESULT(WINAPI * create)(const GUID*, IDirectSound8**, IUnknown*) = (void*)GetProcAddress(m, "DirectSoundCreate8");
    HRESULT(WINAPI * enumerate)(LPDSENUMCALLBACKA, void*) = (void*)GetProcAddress(m, "DirectSoundEnumerateA");
    OK(enumerate(count, &devices)); CHECK(devices == 2);
    IDirectSound8* s; IDirectSoundBuffer *primary, *b, *copy; DSCAPS caps = {sizeof caps};
    OK(create(0, &s, 0)); OK(IDirectSound8_SetCooperativeLevel(s, window(64, 64), DSSCL_PRIORITY));
    OK(IDirectSound8_GetCaps(s, &caps)); CHECK(caps.dwMaxSecondarySampleRate >= 100000);

    WAVEFORMATEX f = {WAVE_FORMAT_PCM, 1, 22050, 44100, 2, 16, 0}, got;
    DSBUFFERDESC d = {sizeof d, DSBCAPS_PRIMARYBUFFER | DSBCAPS_CTRL3D};
    OK(IDirectSound8_CreateSoundBuffer(s, &d, &primary, 0)); OK(IDirectSoundBuffer_SetFormat(primary, &f));
    DWORD n = 0; OK(IDirectSoundBuffer_GetFormat(primary, &got, sizeof got, &n)); CHECK(n == 18 && got.nSamplesPerSec == 22050);
    IDirectSound3DListener* l; D3DVECTOR at; float number = 0;
    OK(IDirectSoundBuffer_QueryInterface(primary, &listener_id, (void**)&l));
    OK(IDirectSound3DListener_SetPosition(l, 1, 2, 3, DS3D_IMMEDIATE)); OK(IDirectSound3DListener_GetPosition(l, &at)); CHECK(at.x == 1 && at.z == 3);

    // A tenth of a second
    d.dwFlags = DSBCAPS_CTRLVOLUME | DSBCAPS_CTRLPOSITIONNOTIFY | DSBCAPS_GETCURRENTPOSITION2; d.dwBufferBytes = 4410; d.lpwfxFormat = &f;
    OK(IDirectSound8_CreateSoundBuffer(s, &d, &b, 0));
    IDirectSoundBuffer8* b8; OK(IDirectSoundBuffer_QueryInterface(b, &buffer8_id, (void**)&b8)); IDirectSoundBuffer8_Release(b8);
    void *p, *q; DWORD pn, qn; LONG volume;
    OK(IDirectSoundBuffer_Lock(b, 4000, 1000, &p, &pn, &q, &qn, 0)); CHECK(pn == 410 && qn == 590 && (char*)q + 4000 == p); ((short*)q)[1] = 77;
    OK(IDirectSoundBuffer_Unlock(b, p, pn, q, qn));
    CHECK(IDirectSoundBuffer_SetPan(b, 5) == DSERR_CONTROLUNAVAIL); OK(IDirectSoundBuffer_SetVolume(b, -600));
    OK(IDirectSoundBuffer_GetVolume(b, &volume)); CHECK(volume == -600);
    OK(IDirectSound8_DuplicateSoundBuffer(s, b, &copy)); OK(IDirectSoundBuffer_Lock(copy, 0, 4, &p, &pn, 0, 0, 0)); CHECK(((short*)p)[1] == 77);

    IDirectSoundNotify* notify; HANDLE events[2] = {CreateEventA(0, 0, 0, 0), CreateEventA(0, 0, 0, 0)};
    DSBPOSITIONNOTIFY notes[2] = {{2000, events[0]}, {DSBPN_OFFSETSTOP, events[1]}};
    OK(IDirectSoundBuffer_QueryInterface(b, &notify_id, (void**)&notify)); OK(IDirectSoundNotify_SetNotificationPositions(notify, 2, notes)); IDirectSoundNotify_Release(notify);
    DWORD status = 9, play = 9, write = 9;
    OK(IDirectSoundBuffer_GetStatus(b, &status)); CHECK(status == 0);
    OK(IDirectSoundBuffer_Play(b, 0, 0, DSBPLAY_LOOPING)); OK(IDirectSoundBuffer_GetStatus(b, &status)); CHECK(status == (DSBSTATUS_PLAYING | DSBSTATUS_LOOPING));
    CHECK(WaitForSingleObject(events[0], 5000) == 0); CHECK(WaitForSingleObject(events[0], 5000) == 0);
    OK(IDirectSoundBuffer_GetCurrentPosition(b, &play, &write)); CHECK(play < 4410 && write < 4410 && play != write);
    CHECK(WaitForSingleObject(events[1], 0) == WAIT_TIMEOUT); OK(IDirectSoundBuffer_Stop(b)); CHECK(WaitForSingleObject(events[1], 0) == 0);
    // Without a loop it ends by itself.
    OK(IDirectSoundBuffer_SetCurrentPosition(b, 100)); OK(IDirectSoundBuffer_Play(b, 0, 0, 0)); CHECK(WaitForSingleObject(events[1], 5000) == 0);
    OK(IDirectSoundBuffer_GetStatus(b, &status)); CHECK(status == 0); OK(IDirectSoundBuffer_GetCurrentPosition(b, &play, 0)); CHECK(play == 0);

    IDirectSound3DBuffer* source; IDirectSoundBuffer* place; d.dwFlags = DSBCAPS_CTRL3D;
    OK(IDirectSound8_CreateSoundBuffer(s, &d, &place, 0)); OK(IDirectSoundBuffer_QueryInterface(place, &source_id, (void**)&source));
    OK(IDirectSound3DBuffer_SetMinDistance(source, 2.5f, DS3D_DEFERRED)); OK(IDirectSound3DListener_CommitDeferredSettings(l));
    OK(IDirectSound3DBuffer_GetMinDistance(source, &number)); CHECK(number == 2.5f);
    IDirectSound3DBuffer_Release(source); CHECK(IDirectSoundBuffer_Release(place) == 0); IDirectSound3DListener_Release(l);
    CHECK(IDirectSoundBuffer_QueryInterface(b, &source_id, (void**)&source) == E_NOINTERFACE);
    IDirectSoundBuffer_Release(copy); CHECK(IDirectSoundBuffer_Release(b) == 0); IDirectSoundBuffer_Release(primary); CHECK(IDirectSound8_Release(s) == 0);
}
