// Exercise SSPI through the table as well as through DLL imports, without a network connection.
#define SECURITY_WIN32
#define SCHANNEL_USE_BLACKLISTS
#include <windows.h>
#include <security.h>
#include <schannel.h>
#include <stdio.h>
#define CHECK(x) do { if (!(x)) { printf("FAIL %d: %s\n", __LINE__, #x); return 1; } } while (0)

int main(void) {
    SecurityFunctionTableA *a = InitSecurityInterfaceA();
    SecurityFunctionTableW *w = InitSecurityInterfaceW();
    CredHandle cred;
    CtxtHandle ctx;
    ULONG flags;
    TimeStamp end;
    SCHANNEL_CRED config = { .dwVersion = SCHANNEL_CRED_VERSION, .grbitEnabledProtocols = SP_PROT_TLS1_2_CLIENT };
    CHECK(a && w && a->dwVersion >= 1);
    PSecPkgInfoA packages = NULL;
    PSecPkgInfoW package = NULL;
    ULONG count = 0;
    CHECK(!a->EnumerateSecurityPackagesA(&count, &packages) && count == 1);
    CHECK(!strcmp(packages->Name, SCHANNEL_NAME_A) && (packages->fCapabilities & SECPKG_FLAG_STREAM));
    CHECK(!FreeContextBuffer(packages));
    CHECK(!QuerySecurityPackageInfoW(UNISP_NAME_W, &package));
    CHECK(!wcscmp(package->Name, UNISP_NAME_W) && package->cbMaxToken >= 16384);
    CHECK(!w->FreeContextBuffer(package));
    CHECK(!EnumerateSecurityPackagesW(&count, &package) && count == 1);
    CHECK(!wcscmp(package->Name, SCHANNEL_NAME_W) && !FreeContextBuffer(package));
    CHECK(!a->QuerySecurityPackageInfoA(SCHANNEL_NAME_A, &packages));
    CHECK(!strcmp(packages->Name, SCHANNEL_NAME_A) && !FreeContextBuffer(packages));
    CHECK(QuerySecurityPackageInfoA("missing", &packages) == SEC_E_SECPKG_NOT_FOUND);
    CHECK(a->AcquireCredentialsHandleA(NULL, "missing", 2, NULL, NULL, NULL, NULL, &cred, NULL)
        == SEC_E_SECPKG_NOT_FOUND);
    CHECK(!w->AcquireCredentialsHandleW(NULL, UNISP_NAME_W, 2, NULL, &config, NULL, NULL, &cred, &end));
    SecPkgCred_SupportedProtocols protocols;
    CHECK(!QueryCredentialsAttributesA(&cred, SECPKG_ATTR_SUPPORTED_PROTOCOLS, &protocols));
    CHECK(protocols.grbitProtocol == SP_PROT_TLS1_2_CLIENT);
    SecPkgCred_CipherStrengths strength;
    CHECK(!w->QueryCredentialsAttributesW(&cred, SECPKG_ATTR_CIPHER_STRENGTHS, &strength));
    CHECK(strength.dwMinimumCipherStrength == 128 && strength.dwMaximumCipherStrength == 256);
    SecPkgCred_SupportedAlgs algorithms;
    CHECK(!a->QueryCredentialsAttributesA(&cred, SECPKG_ATTR_SUPPORTED_ALGS, &algorithms));
    CHECK(algorithms.cSupportedAlgs && algorithms.palgSupportedAlgs[0] == CALG_AES_128);
    CHECK(!FreeContextBuffer(algorithms.palgSupportedAlgs));
    SecBuffer out = { 0, SECBUFFER_EMPTY, NULL };
    SecBufferDesc output = { 0, 1, &out };
    ULONG request = ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_CONFIDENTIALITY | ISC_REQ_STREAM;
    CHECK(a->InitializeSecurityContextA(&cred, NULL, "localhost", request, 0, 0, NULL, 0, &ctx, &output,
        &flags, NULL) == SEC_I_CONTINUE_NEEDED);
    CHECK(out.BufferType == SECBUFFER_TOKEN && (flags & ISC_RET_ALLOCATED_MEMORY));
    CHECK(out.cbBuffer > 5 && *(BYTE *)out.pvBuffer == 22);
    CHECK(!a->FreeContextBuffer(out.pvBuffer));
    out = (SecBuffer){ 0, SECBUFFER_TOKEN, NULL };
    BYTE alert[] = { 21, 3, 3, 0, 2, 2, 40 };
    SecBuffer in[] = { { 3, SECBUFFER_TOKEN, alert }, { 0 } };
    SecBufferDesc input = { 0, 2, in };
    CHECK(InitializeSecurityContextW(&cred, &ctx, L"localhost", request, 0, 0, &input, 0, &ctx, &output,
        &flags, NULL) == SEC_E_INCOMPLETE_MESSAGE);
    CHECK(in[1].BufferType == SECBUFFER_MISSING && in[1].cbBuffer == 2);
    in[0].cbBuffer = sizeof alert;
    in[1] = (SecBuffer){0};
    CHECK(InitializeSecurityContextW(&cred, &ctx, L"localhost", request, 0, 0, &input, 0, &ctx, &output,
        &flags, NULL) < 0);
    if (out.pvBuffer) FreeContextBuffer(out.pvBuffer);
    CHECK(!DeleteSecurityContext(&ctx) && DeleteSecurityContext(&ctx) == SEC_E_INVALID_HANDLE);
    CHECK(!FreeCredentialsHandle(&cred) && FreeCredentialsHandle(&cred) == SEC_E_INVALID_HANDLE);
    CHECK(!AcquireCredentialsHandleA(NULL, SCHANNEL_NAME_A, 2, NULL, NULL, NULL, NULL, &cred, NULL));
    CHECK(!w->FreeCredentialsHandle(&cred));
    TLS_PARAMETERS tls = { .grbitDisabledProtocols = SP_PROT_TLS1_2_CLIENT | SP_PROT_TLS1_3_CLIENT };
    SCH_CREDENTIALS modern = { .dwVersion = SCH_CREDENTIALS_VERSION, .cTlsParameters = 1, .pTlsParameters = &tls,
        .dwFlags = SCH_USE_STRONG_CRYPTO | SCH_CRED_REVOCATION_CHECK_CHAIN | SCH_CRED_AUTO_CRED_VALIDATION };
    CHECK(AcquireCredentialsHandleA(NULL, UNISP_NAME_A, 2, NULL, &modern, NULL, NULL, &cred, NULL)
        == SEC_E_UNSUPPORTED_FUNCTION);
    tls.grbitDisabledProtocols = SP_PROT_TLS1_2_CLIENT;
    CHECK(!AcquireCredentialsHandleA(NULL, UNISP_NAME_A, 2, NULL, &modern, NULL, NULL, &cred, NULL));
    CHECK(!QueryCredentialsAttributesW(&cred, SECPKG_ATTR_SUPPORTED_PROTOCOLS, &protocols));
    CHECK(protocols.grbitProtocol == SP_PROT_TLS1_3_CLIENT);
    CHECK(InitializeSecurityContextW(&cred, NULL, NULL, request, 0, 0, NULL, 0, &ctx, &output,
        &flags, NULL) == SEC_E_TARGET_UNKNOWN);
    CHECK(!FreeCredentialsHandle(&cred));
    CHECK(QueryCredentialsAttributesW(&cred, SECPKG_ATTR_SUPPORTED_PROTOCOLS, &protocols) == SEC_E_INVALID_HANDLE);
    HMODULE secur32 = GetModuleHandleA("secur32.dll");
    CHECK(secur32 && GetProcAddress(secur32, "InitSecurityInterfaceW") && !GetProcAddress(secur32, "XInputGetState"));
    return 42;
}
