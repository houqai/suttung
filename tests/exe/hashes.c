// The hashes of bcrypt.dll and advapi32.dll, with results that everybody knows.
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <bcrypt.h>
#include <wincrypt.h>

static int failures;
#define CHECK(x) ((x) ? (void)0 : (void)(failures++, printf("FAIL line %d: %s\n", __LINE__, #x)))

static int is(const BYTE *bytes, DWORD len, const char *wanted) {
    char text[129] = "";
    for (DWORD i = 0; i < len; i++) sprintf(text + i * 2, "%02x", bytes[i]);
    return !strcmp(text, wanted);
}
#define ABC_SHA256 "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"

int main(void) {
    BYTE out[64];
    DWORD size = 0, n = 0;
    BCRYPT_ALG_HANDLE algorithm;
    BCRYPT_HASH_HANDLE hash, copy;
    CHECK(BCryptOpenAlgorithmProvider(&algorithm, BCRYPT_SHA256_ALGORITHM, NULL, 0) == 0);
    CHECK(BCryptGetProperty(algorithm, BCRYPT_HASH_LENGTH, (BYTE *)&size, 4, &n, 0) == 0 && size == 32 && n == 4);
    CHECK(BCryptGetProperty(algorithm, BCRYPT_OBJECT_LENGTH, (BYTE *)&size, 4, &n, 0) == 0 && size > 0);
    CHECK(BCryptGetProperty(algorithm, BCRYPT_HASH_LENGTH, (BYTE *)&size, 2, &n, 0) != 0);
    CHECK(BCryptCreateHash(algorithm, &hash, NULL, 0, NULL, 0, 0) == 0);
    CHECK(BCryptHashData(hash, (BYTE *)"ab", 2, 0) == 0 && BCryptDuplicateHash(hash, &copy, NULL, 0, 0) == 0);
    CHECK(BCryptHashData(hash, (BYTE *)"c", 1, 0) == 0 && BCryptHashData(copy, (BYTE *)"c", 1, 0) == 0);
    CHECK(BCryptFinishHash(hash, out, 31, 0) != 0);
    CHECK(BCryptFinishHash(hash, out, 32, 0) == 0 && is(out, 32, ABC_SHA256));
    memset(out, 0, 32);
    CHECK(BCryptFinishHash(copy, out, 32, 0) == 0 && is(out, 32, ABC_SHA256));
    CHECK(BCryptDestroyHash(hash) == 0 && BCryptDestroyHash(copy) == 0 && BCryptDestroyHash(copy) != 0);
    CHECK(BCryptCloseAlgorithmProvider(algorithm, 0) == 0);

    // With a key, and used twice.
    CHECK(BCryptOpenAlgorithmProvider(&algorithm, BCRYPT_MD5_ALGORITHM, NULL, BCRYPT_ALG_HANDLE_HMAC_FLAG) == 0);
    CHECK(BCryptCreateHash(algorithm, &hash, NULL, 0, (BYTE *)"Jefe", 4, BCRYPT_HASH_REUSABLE_FLAG) == 0);
    for (int i = 0; i < 2; i++) {
        CHECK(BCryptHashData(hash, (BYTE *)"what do ya want for nothing?", 28, 0) == 0);
        CHECK(BCryptFinishHash(hash, out, 16, 0) == 0 && is(out, 16, "750c783e6ab0b503eaa86e310a5db738"));
    }
    BCryptDestroyHash(hash);
    CHECK(BCryptOpenAlgorithmProvider(&algorithm, L"NOTHING", NULL, 0) != 0 && algorithm == NULL);

    HCRYPTPROV provider;
    HCRYPTHASH old;
    CHECK(CryptAcquireContextA(&provider, NULL, NULL, PROV_RSA_AES, CRYPT_VERIFYCONTEXT));
    CHECK(CryptCreateHash(provider, CALG_SHA1, 0, 0, &old) && CryptHashData(old, (BYTE *)"abc", 3, 0));
    n = 4;
    CHECK(CryptGetHashParam(old, HP_HASHSIZE, (BYTE *)&size, &n, 0) && size == 20);
    CHECK(CryptGetHashParam(old, HP_HASHVAL, NULL, &n, 0) && n == 20);
    for (int i = 0; i < 2; i++)
        CHECK(CryptGetHashParam(old, HP_HASHVAL, out, &n, 0) && is(out, n, "a9993e364706816aba3e25717850c26c9cd0d89d"));
    CHECK(!CryptHashData(old, (BYTE *)"d", 1, 0) && CryptDestroyHash(old) && !CryptDestroyHash(old));
    CHECK(!CryptCreateHash(provider, CALG_AES_256, 0, 0, &old) && CryptReleaseContext(provider, 0));
    return failures ? 1 : 42;
}
