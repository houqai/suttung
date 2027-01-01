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

/// The example of NIST for AES with 128 bits, and texts that do not fill their blocks.
static void ciphers(void) {
    static const BYTE secret[16] = {0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf, 0x4f, 0x3c};
    static BYTE text[16] = {0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93, 0x17, 0x2a};
    BYTE start[16], out[64], blob[64];
    DWORD size = 0, n = 0;
    BCRYPT_ALG_HANDLE algorithm;
    BCRYPT_KEY_HANDLE key, copy;
    CHECK(BCryptOpenAlgorithmProvider(&algorithm, BCRYPT_AES_ALGORITHM, NULL, 0) == 0);
    CHECK(BCryptGetProperty(algorithm, BCRYPT_BLOCK_LENGTH, (BYTE *)&size, 4, &n, 0) == 0 && size == 16);
    CHECK(BCryptSetProperty(algorithm, BCRYPT_CHAINING_MODE, (BYTE *)L"ChainingModeNone", 34, 0) != 0);
    CHECK(BCryptSetProperty(algorithm, BCRYPT_CHAINING_MODE, (BYTE *)BCRYPT_CHAIN_MODE_CBC, sizeof BCRYPT_CHAIN_MODE_CBC, 0) == 0);
    CHECK(BCryptGenerateSymmetricKey(algorithm, &key, NULL, 0, (BYTE *)secret, 15, 0) != 0);
    CHECK(BCryptGenerateSymmetricKey(algorithm, &key, NULL, 0, (BYTE *)secret, 16, 0) == 0);
    for (BYTE i = 0; i < 16; i++) start[i] = i;
    CHECK(BCryptEncrypt(key, text, 16, NULL, start, 16, out, 16, &n, 0) == 0 && n == 16);
    CHECK(is(out, 16, "7649abac8119b246cee98e9b12e9197d") && !memcmp(start, out, 16));
    CHECK(BCryptEncrypt(key, text, 15, NULL, start, 16, out, 16, &n, 0) != 0);

    // With padding, in the place of the input, and with a key that went through a blob.
    CHECK(BCryptExportKey(key, NULL, BCRYPT_KEY_DATA_BLOB, blob, sizeof blob, &size, 0) == 0 && size == 28);
    CHECK(BCryptImportKey(algorithm, NULL, BCRYPT_KEY_DATA_BLOB, &copy, NULL, 0, blob, size, 0) == 0);
    strcpy((char *)out, "twenty bytes of text");
    memset(start, 1, 16);
    CHECK(BCryptEncrypt(key, out, 20, NULL, start, 16, NULL, 0, &n, BCRYPT_BLOCK_PADDING) == 0 && n == 32);
    CHECK(BCryptEncrypt(key, out, 20, NULL, start, 16, out, 31, &n, BCRYPT_BLOCK_PADDING) != 0);
    CHECK(BCryptEncrypt(key, out, 20, NULL, start, 16, out, 32, &n, BCRYPT_BLOCK_PADDING) == 0 && n == 32);
    memset(start, 1, 16);
    CHECK(BCryptDecrypt(copy, out, 32, NULL, start, 16, out, 64, &n, BCRYPT_BLOCK_PADDING) == 0 && n == 20);
    CHECK(!memcmp(out, "twenty bytes of text", 20));
    // Test case 2 of GCM: zeros everywhere. Then some open text too, and a change that must be noticed.
    BYTE zeros[16] = {0}, tag[16];
    BCRYPT_KEY_HANDLE sealing;
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO more;
    BCRYPT_INIT_AUTH_MODE_INFO(more);
    more.pbNonce = zeros, more.cbNonce = 12, more.pbTag = tag, more.cbTag = 16;
    CHECK(BCryptSetProperty(algorithm, BCRYPT_CHAINING_MODE, (BYTE *)BCRYPT_CHAIN_MODE_GCM, sizeof BCRYPT_CHAIN_MODE_GCM, 0) == 0);
    CHECK(BCryptGenerateSymmetricKey(algorithm, &sealing, NULL, 0, zeros, 16, 0) == 0);
    CHECK(BCryptEncrypt(sealing, zeros, 16, &more, NULL, 0, out, 16, &n, 0) == 0 && n == 16);
    CHECK(is(out, 16, "0388dace60b6a392f328c2b971b2fe78") && is(tag, 16, "ab6e47d42cec13bdf53a67b21257bddf"));
    more.pbAuthData = text, more.cbAuthData = 13;
    CHECK(BCryptEncrypt(sealing, (BYTE *)"twenty bytes of text", 20, &more, NULL, 0, out, 64, &n, 0) == 0 && n == 20);
    CHECK(BCryptDecrypt(sealing, out, 20, &more, NULL, 0, out + 32, 32, &n, 0) == 0 && !memcmp(out + 32, "twenty bytes of text", 20));
    out[3] ^= 1;
    memset(out + 32, 0, 32);
    CHECK(BCryptDecrypt(sealing, out, 20, &more, NULL, 0, out + 32, 32, &n, 0) == (NTSTATUS)0xc000a002 && !out[32]);
    CHECK(BCryptDestroyKey(sealing) == 0);
    CHECK(BCryptDestroyKey(key) == 0 && BCryptDestroyKey(key) != 0 && BCryptDestroyKey(copy) == 0);
    CHECK(BCryptCloseAlgorithmProvider(algorithm, 0) == 0);
    // Nobody checks signatures here, so they are never good.
    CHECK(BCryptOpenAlgorithmProvider(&algorithm, BCRYPT_RSA_ALGORITHM, NULL, 0) != 0 && !algorithm);
    CHECK(BCryptVerifySignature(NULL, NULL, out, 32, out, 32, 0) != 0);
}

int main(void) {
    ciphers();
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
