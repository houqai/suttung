// Signatures of files. With a path, and the number of a signature, prints what WinVerifyTrust says about it.
#include <windows.h>
#include <bcrypt.h>
#include <softpub.h>
#include <stdio.h>
#include <stdlib.h>
#include <wintrust.h>
#include "message.h"

#define CHECK(x) do { if (!(x)) { printf("FAIL line %d, error %lx\n", __LINE__, GetLastError()); return 1; } } while (0)

static WINTRUST_SIGNATURE_SETTINGS settings;

static LONG verify(const WCHAR *path, DWORD choice) {
    static GUID action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    WINTRUST_FILE_INFO file = { sizeof file, path };
    WINTRUST_DATA data = { sizeof data };
    data.dwUIChoice = WTD_UI_NONE;
    data.dwUnionChoice = choice;
    data.pFile = &file;
    data.pSignatureSettings = &settings;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    LONG result = WinVerifyTrust(NULL, &action, &data);
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    if (WinVerifyTrust(NULL, &action, &data)) return -1;
    return result;
}

// Takes a signed message apart, like programs that look for a certain signer.
static int check_message(void) {
    DWORD encoding = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, size = 0, count = 0;
    HCRYPTMSG opened = CryptMsgOpenToDecode(encoding, 0, 0, 0, NULL, NULL);
    CHECK(opened && CryptMsgUpdate(opened, message, 100, FALSE));
    CHECK(CryptMsgUpdate(opened, message + 100, sizeof message - 100, TRUE));
    CHECK(CryptMsgGetParam(opened, CMSG_SIGNER_INFO_PARAM, 0, NULL, &size) && size > sizeof(CMSG_SIGNER_INFO));
    CMSG_SIGNER_INFO *signer = malloc(size);
    DWORD small = 8;
    CHECK(!CryptMsgGetParam(opened, CMSG_SIGNER_INFO_PARAM, 0, signer, &small) && GetLastError() == ERROR_MORE_DATA && small == size);
    CHECK(CryptMsgGetParam(opened, CMSG_SIGNER_INFO_PARAM, 0, signer, &size));
    // The lowest byte of a number is the first.
    CHECK(signer->SerialNumber.cbData == 5 && !memcmp(signer->SerialNumber.pbData, "\x55\x44\x33\x22\x11", 5));
    CHECK(!strcmp(signer->HashAlgorithm.pszObjId, "2.16.840.1.101.3.4.2.1") && signer->EncryptedHash.cbData == 256);
    CHECK(signer->AuthAttrs.cAttr == 3 && signer->UnauthAttrs.cAttr == 0);
    BOOL has_hash = FALSE;
    for (DWORD i = 0; i < signer->AuthAttrs.cAttr; i++) {
        CRYPT_ATTRIBUTE *a = &signer->AuthAttrs.rgAttr[i];
        if (!strcmp(a->pszObjId, "1.2.840.113549.1.9.4")) has_hash = a->cValue == 1 && a->rgValue[0].cbData == 34;
    }
    CHECK(has_hash);

    HCERTSTORE store = CertOpenStore(CERT_STORE_PROV_MSG, encoding, 0, 0, opened);
    CERT_INFO wanted = { 0 };
    wanted.Issuer = signer->Issuer;
    wanted.SerialNumber = signer->SerialNumber;
    const CERT_CONTEXT *found = CertFindCertificateInStore(store, encoding, 0, CERT_FIND_SUBJECT_CERT, &wanted, NULL);
    CHECK(found && found->pCertInfo->Subject.cbData == wanted.Issuer.cbData);
    SYSTEMTIME end;
    CHECK(FileTimeToSystemTime(&found->pCertInfo->NotAfter, &end) && end.wYear == 2046 && end.wMonth == 1 && end.wDay == 1);
    CRYPT_BIT_BLOB key = found->pCertInfo->SubjectPublicKeyInfo.PublicKey;
    BCRYPT_RSAKEY_BLOB *numbers = NULL;
    CHECK(CryptDecodeObjectEx(encoding, CNG_RSA_PUBLIC_KEY_BLOB, key.pbData, key.cbData, CRYPT_DECODE_ALLOC_FLAG, NULL, &numbers, &size));
    CHECK(numbers->Magic == BCRYPT_RSAPUBLIC_MAGIC && numbers->BitLength == 2048 && numbers->cbModulus == 256);
    CHECK(numbers->cbPublicExp == 3 && size == sizeof *numbers + 3 + 256 && !memcmp(numbers + 1, "\x01\x00\x01", 3));
    LocalFree(numbers);
    wanted.SerialNumber.cbData = 4;
    CHECK(!CertFindCertificateInStore(store, encoding, 0, CERT_FIND_SUBJECT_CERT, &wanted, found));
    CHECK(CertCloseStore(store, 0) && CryptMsgGetParam(opened, CMSG_CERT_COUNT_PARAM, 0, &count, &(DWORD){ 4 }) && count == 1);
    CHECK(CryptMsgClose(opened));
    free(signer);

    // Half of it is not a message.
    opened = CryptMsgOpenToDecode(encoding, 0, 0, 0, NULL, NULL);
    CHECK(!CryptMsgUpdate(opened, message, sizeof message / 2, TRUE) && CryptMsgClose(opened));
    return 42;
}

int main(int argc, char **argv) {
    WCHAR path[MAX_PATH];
    settings.cbStruct = sizeof settings;
    settings.dwFlags = WSS_VERIFY_SPECIFIC | WSS_GET_SECONDARY_SIG_COUNT;
    if (argc > 1) {
        settings.dwIndex = argc > 2 ? atoi(argv[2]) : 0;
        MultiByteToWideChar(CP_ACP, 0, argv[1], -1, path, MAX_PATH);
        LONG result = verify(path, WTD_CHOICE_FILE);
        printf("%lx, %lu others\n", result, settings.cSecondarySigs);
        return 0;
    }
    CHECK(GetModuleFileNameW(NULL, path, MAX_PATH));
    // A file without a signature is never good.
    CHECK(verify(path, WTD_CHOICE_FILE) == TRUST_E_NOSIGNATURE);
    CHECK(verify(L"no such file.dll", WTD_CHOICE_FILE) != 0);
    CHECK(verify(path, WTD_CHOICE_CATALOG) != 0);
    GUID unknown = { 1, 2, 3 };
    WINTRUST_DATA data = { sizeof data };
    CHECK(WinVerifyTrust(NULL, &unknown, &data) == (LONG)TRUST_E_PROVIDER_UNKNOWN);
    return check_message();
}
