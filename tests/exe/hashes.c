// The hashes of bcrypt.dll and advapi32.dll, with results that everybody knows.
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <bcrypt.h>
#include <wincrypt.h>
#include "rsa_key.h"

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
    // Without a key no signature is good, and other keys in pairs are not known.
    CHECK(BCryptVerifySignature(NULL, NULL, out, 32, out, 32, 0) != 0);
    CHECK(BCryptOpenAlgorithmProvider(&algorithm, BCRYPT_ECDSA_P256_ALGORITHM, NULL, 0) != 0 && !algorithm);
}

#define BAD_SIGNATURE ((NTSTATUS)0xc000a000)
/// RSA with a key, signatures and a text from OpenSSL, and then with a new key.
static void rsa(void) {
    struct { BCRYPT_RSAKEY_BLOB head; BYTE exponent[3], modulus[128], primes[2][64]; } blob = {
        {BCRYPT_RSAPRIVATE_MAGIC, 1024, 3, 128, 64, 64}, {1, 0, 1}};
    memcpy(blob.modulus, rsa_modulus, 128);
    memcpy(blob.primes[0], rsa_prime_1, 64), memcpy(blob.primes[1], rsa_prime_2, 64);
    const DWORD public_size = sizeof blob.head + 3 + 128, private_size = public_size + 128;
    BYTE hash[32], out[2048], other[2048], changed[128];
    DWORD n = 0, size = 0;
    BCRYPT_ALG_HANDLE algorithm;
    BCRYPT_KEY_HANDLE key, public_key, copy;
    BCRYPT_PKCS1_PADDING_INFO pkcs1 = {BCRYPT_SHA256_ALGORITHM};
    BCRYPT_PSS_PADDING_INFO pss = {BCRYPT_SHA256_ALGORITHM, 20};
    BCRYPT_OAEP_PADDING_INFO oaep = {BCRYPT_SHA256_ALGORITHM, (BYTE *)"label", 5};
    CHECK(BCryptHash(BCRYPT_SHA256_ALG_HANDLE, NULL, 0, (BYTE *)"abc", 3, hash, 32) == 0);
    CHECK(BCryptOpenAlgorithmProvider(&algorithm, BCRYPT_RSA_ALGORITHM, NULL, 0) == 0);

    CHECK(BCryptImportKeyPair(algorithm, NULL, BCRYPT_RSAPRIVATE_BLOB, &key, (BYTE *)&blob, private_size, 0) == 0);
    CHECK(BCryptImportKeyPair(algorithm, NULL, BCRYPT_RSAPRIVATE_BLOB, &copy, (BYTE *)&blob, private_size - 1, 0) != 0);
    CHECK(BCryptImportKeyPair(algorithm, NULL, BCRYPT_RSAPUBLIC_BLOB, &copy, (BYTE *)&blob, public_size, 0) != 0);
    blob.primes[1][63] ^= 2;
    CHECK(BCryptImportKeyPair(algorithm, NULL, BCRYPT_RSAPRIVATE_BLOB, &copy, (BYTE *)&blob, private_size, 0) != 0);
    blob.head.Magic = BCRYPT_RSAPUBLIC_MAGIC, blob.head.cbPrime1 = blob.head.cbPrime2 = 0;
    CHECK(BCryptImportKeyPair(algorithm, NULL, BCRYPT_RSAPUBLIC_BLOB, &public_key, (BYTE *)&blob, public_size, 0) == 0);
    CHECK(BCryptGetProperty(key, BCRYPT_KEY_LENGTH, (BYTE *)&size, 4, &n, 0) == 0 && size == 1024);
    CHECK(BCryptGetProperty(key, BCRYPT_SIGNATURE_LENGTH, (BYTE *)&size, 4, &n, 0) == 0 && size == 128);

    // Signatures of OpenSSL are good, and only for this hash and in this form.
    BYTE *signed_1 = (BYTE *)rsa_pkcs1_signature, *signed_2 = (BYTE *)rsa_pss_signature;
    CHECK(BCryptVerifySignature(public_key, &pkcs1, hash, 32, signed_1, 128, BCRYPT_PAD_PKCS1) == 0);
    CHECK(BCryptVerifySignature(public_key, &pss, hash, 32, signed_2, 128, BCRYPT_PAD_PSS) == 0);
    CHECK(BCryptVerifySignature(public_key, &pkcs1, hash, 32, signed_2, 128, BCRYPT_PAD_PKCS1) == BAD_SIGNATURE);
    CHECK(BCryptVerifySignature(public_key, &pss, hash, 32, signed_1, 128, BCRYPT_PAD_PSS) == BAD_SIGNATURE);
    CHECK(BCryptVerifySignature(public_key, &pkcs1, hash, 32, signed_1, 127, BCRYPT_PAD_PKCS1) == BAD_SIGNATURE);
    CHECK(BCryptVerifySignature(public_key, &pkcs1, hash, 32, signed_1, 128, 0) != 0);
    CHECK(BCryptVerifySignature(public_key, &pkcs1, hash, 20, signed_1, 128, BCRYPT_PAD_PKCS1) != 0);
    pss.cbSalt = 32;
    CHECK(BCryptVerifySignature(public_key, &pss, hash, 32, signed_2, 128, BCRYPT_PAD_PSS) == BAD_SIGNATURE);
    for (int i = 0; i < 128; i += 21) {
        memcpy(changed, rsa_pkcs1_signature, 128), changed[i] ^= 4;
        CHECK(BCryptVerifySignature(public_key, &pkcs1, hash, 32, changed, 128, BCRYPT_PAD_PKCS1) == BAD_SIGNATURE);
    }
    hash[5] ^= 1;
    CHECK(BCryptVerifySignature(public_key, &pkcs1, hash, 32, signed_1, 128, BCRYPT_PAD_PKCS1) == BAD_SIGNATURE);
    hash[5] ^= 1;
    memset(changed, 0, 128);
    CHECK(BCryptVerifySignature(public_key, &pkcs1, hash, 32, changed, 128, BCRYPT_PAD_PKCS1) == BAD_SIGNATURE);

    // PKCS #1 always gives the same signature, PSS another one each time.
    CHECK(BCryptSignHash(key, &pkcs1, hash, 32, NULL, 0, &n, BCRYPT_PAD_PKCS1) == 0 && n == 128);
    CHECK(BCryptSignHash(key, &pkcs1, hash, 32, out, 127, &n, BCRYPT_PAD_PKCS1) == (NTSTATUS)0xc0000023);
    CHECK(BCryptSignHash(key, &pkcs1, hash, 32, out, 128, &n, BCRYPT_PAD_PKCS1) == 0 && !memcmp(out, rsa_pkcs1_signature, 128));
    CHECK(BCryptSignHash(public_key, &pkcs1, hash, 32, out, 128, &n, BCRYPT_PAD_PKCS1) != 0);
    CHECK(BCryptSignHash(key, &pss, hash, 32, out, 128, &n, BCRYPT_PAD_PSS) == 0);
    CHECK(BCryptSignHash(key, &pss, hash, 32, other, 128, &n, BCRYPT_PAD_PSS) == 0 && memcmp(out, other, 128));
    CHECK(BCryptVerifySignature(public_key, &pss, hash, 32, out, 128, BCRYPT_PAD_PSS) == 0);

    // Texts.
    CHECK(BCryptDecrypt(key, (BYTE *)rsa_oaep_text, 128, &oaep, NULL, 0, out, 128, &n, BCRYPT_PAD_OAEP) == 0);
    CHECK(n == 12 && !memcmp(out, "a short text", 12));
    oaep.cbLabel = 4;
    CHECK(BCryptDecrypt(key, (BYTE *)rsa_oaep_text, 128, &oaep, NULL, 0, out, 128, &n, BCRYPT_PAD_OAEP) != 0);
    CHECK(BCryptEncrypt(public_key, hash, 32, &oaep, NULL, 0, out, 128, &n, BCRYPT_PAD_OAEP) == 0 && n == 128);
    CHECK(BCryptDecrypt(key, out, 128, &oaep, NULL, 0, out, 128, &n, BCRYPT_PAD_OAEP) == 0 && n == 32 && !memcmp(out, hash, 32));
    CHECK(BCryptEncrypt(public_key, hash, 32, NULL, NULL, 0, out, 128, &n, BCRYPT_PAD_PKCS1) == 0 && n == 128);
    CHECK(BCryptDecrypt(public_key, out, 128, NULL, NULL, 0, other, 128, &n, BCRYPT_PAD_PKCS1) != 0);
    CHECK(BCryptDecrypt(key, out, 128, NULL, NULL, 0, other, 31, &n, BCRYPT_PAD_PKCS1) != 0 && n == 32);
    CHECK(BCryptDecrypt(key, out, 128, NULL, NULL, 0, other, 128, &n, BCRYPT_PAD_PKCS1) == 0 && n == 32 && !memcmp(other, hash, 32));
    CHECK(BCryptEncrypt(public_key, out, 118, NULL, NULL, 0, out, 128, &n, BCRYPT_PAD_PKCS1) != 0);
    memset(out, 0, 128), out[127] = 2;
    CHECK(BCryptEncrypt(public_key, out, 128, NULL, NULL, 0, out, 128, &n, BCRYPT_PAD_NONE) == 0);
    CHECK(BCryptDecrypt(key, out, 128, NULL, NULL, 0, out, 128, &n, BCRYPT_PAD_NONE) == 0 && n == 128 && out[127] == 2 && !out[0]);

    // All forms of a key. Who has the public one cannot get the other.
    LPCWSTR forms[] = {BCRYPT_RSAPRIVATE_BLOB, BCRYPT_RSAFULLPRIVATE_BLOB, LEGACY_RSAPRIVATE_BLOB};
    for (int i = 0; i < 3; i++) {
        CHECK(BCryptExportKey(key, NULL, forms[i], out, sizeof out, &size, 0) == 0);
        CHECK(BCryptImportKeyPair(algorithm, NULL, forms[i], &copy, out, size, 0) == 0);
        CHECK(BCryptSignHash(copy, &pkcs1, hash, 32, out, 128, &n, BCRYPT_PAD_PKCS1) == 0 && !memcmp(out, rsa_pkcs1_signature, 128));
        CHECK(BCryptExportKey(public_key, NULL, forms[i], out, sizeof out, &size, 0) != 0);
        CHECK(BCryptDestroyKey(copy) == 0);
    }
    CHECK(BCryptExportKey(key, NULL, BCRYPT_RSAPUBLIC_BLOB, out, sizeof out, &size, 0) == 0);
    CHECK(size == public_size && !memcmp(out, &blob, size));
    CHECK(BCryptExportKey(key, NULL, LEGACY_RSAPUBLIC_BLOB, out, sizeof out, &size, 0) == 0 && size == 20 + 128);
    CHECK(out[0] == PUBLICKEYBLOB && out[20] == rsa_modulus[127] && *(DWORD *)(out + 16) == 65537);
    CHECK(BCryptImportKeyPair(algorithm, NULL, LEGACY_RSAPUBLIC_BLOB, &copy, out, size, 0) == 0);
    CHECK(BCryptVerifySignature(copy, &pkcs1, hash, 32, signed_1, 128, BCRYPT_PAD_PKCS1) == 0 && BCryptDestroyKey(copy) == 0);

    // A new key, whose size can change until it is finished.
    size = 2048;
    CHECK(BCryptGenerateKeyPair(algorithm, &copy, 1000, 0) != 0 && BCryptGenerateKeyPair(algorithm, &copy, 1024, 0) == 0);
    CHECK(BCryptSetProperty(copy, BCRYPT_KEY_LENGTH, (BYTE *)&size, 4, 0) == 0);
    CHECK(BCryptSignHash(copy, &pkcs1, hash, 32, out, 256, &n, BCRYPT_PAD_PKCS1) != 0);
    CHECK(BCryptFinalizeKeyPair(copy, 0) == 0 && BCryptFinalizeKeyPair(copy, 0) != 0);
    CHECK(BCryptSignHash(copy, &pss, hash, 32, out, 256, &n, BCRYPT_PAD_PSS) == 0 && n == 256);
    CHECK(BCryptVerifySignature(copy, &pss, hash, 32, out, 256, BCRYPT_PAD_PSS) == 0);
    CHECK(BCryptDestroyKey(copy) == 0 && BCryptDestroyKey(key) == 0 && BCryptDestroyKey(public_key) == 0);
    CHECK(BCryptVerifySignature(public_key, &pkcs1, hash, 32, signed_1, 128, BCRYPT_PAD_PKCS1) != 0);
    CHECK(BCryptCloseAlgorithmProvider(algorithm, 0) == 0);
}

int main(void) {
    ciphers();
    rsa();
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
