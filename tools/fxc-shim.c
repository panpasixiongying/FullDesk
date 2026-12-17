/*
 * Lightweight HLSL fxc.exe compatible shim backed by Windows system d3dcompiler_47.dll.
 * Enables true `cargo build --release -p nndesk-desktop` (embedded precompiled DXBC shaders,
 * zero runtime path dependencies, windows_subsystem="windows", ~/.nndesk data dir) even when
 * Windows SDK fxc.exe is not installed.
 *
 * Supported invocation (as used by gpui-pre-windows build.rs):
 *   fxc-shim.exe /T <target> /E <entry> /Fh <out_header> /Vn <var_name> [/O3] <shader_file>
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct ID3D10BlobVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *This, const void *riid, void **ppvObject);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *This);
    ULONG   (STDMETHODCALLTYPE *Release)(void *This);
    void*   (STDMETHODCALLTYPE *GetBufferPointer)(void *This);
    SIZE_T  (STDMETHODCALLTYPE *GetBufferSize)(void *This);
} ID3D10BlobVtbl;

typedef struct ID3D10Blob {
    const ID3D10BlobVtbl *lpVtbl;
} ID3D10Blob;

typedef HRESULT (WINAPI *PFN_D3DCompileFromFile)(
    LPCWSTR pFileName,
    const void *pDefines,
    void *pInclude,
    LPCSTR pEntrypoint,
    LPCSTR pTarget,
    UINT Flags1,
    UINT Flags2,
    ID3D10Blob **ppCode,
    ID3D10Blob **ppErrorMsgs
);

#define D3D_COMPILE_STANDARD_FILE_INCLUDE ((void*)(UINT_PTR)1)
#define D3DCOMPILE_OPTIMIZATION_LEVEL3    (1u << 15)

int main(int argc, char **argv) {
    const char *target = NULL;
    const char *entry = NULL;
    const char *out_header = NULL;
    const char *var_name = "g_shader";
    const char *shader_file = NULL;
    UINT flags1 = 0;

    for (int i = 1; i < argc; ++i) {
        if ((_stricmp(argv[i], "/T") == 0 || _stricmp(argv[i], "-T") == 0) && i + 1 < argc) {
            target = argv[++i];
        } else if ((_stricmp(argv[i], "/E") == 0 || _stricmp(argv[i], "-E") == 0) && i + 1 < argc) {
            entry = argv[++i];
        } else if ((_stricmp(argv[i], "/Fh") == 0 || _stricmp(argv[i], "-Fh") == 0) && i + 1 < argc) {
            out_header = argv[++i];
        } else if ((_stricmp(argv[i], "/Vn") == 0 || _stricmp(argv[i], "-Vn") == 0) && i + 1 < argc) {
            var_name = argv[++i];
        } else if (_stricmp(argv[i], "/O3") == 0 || _stricmp(argv[i], "-O3") == 0) {
            flags1 |= D3DCOMPILE_OPTIMIZATION_LEVEL3;
        } else if (argv[i][0] != '/' && argv[i][0] != '-') {
            shader_file = argv[i];
        }
    }

    if (!target || !entry || !out_header || !shader_file) {
        fprintf(stderr, "Usage: fxc-shim /T <target> /E <entry> /Fh <header> /Vn <var> [/O3] <file>\n");
        return 2;
    }

    HMODULE dll = LoadLibraryW(L"d3dcompiler_47.dll");
    if (!dll) {
        fprintf(stderr, "Failed to load system d3dcompiler_47.dll (err=%lu)\n", GetLastError());
        return 3;
    }
    PFN_D3DCompileFromFile fn = (PFN_D3DCompileFromFile)(void*)GetProcAddress(dll, "D3DCompileFromFile");
    if (!fn) {
        fprintf(stderr, "Failed to resolve D3DCompileFromFile\n");
        return 4;
    }

    int wlen = MultiByteToWideChar(CP_UTF8, 0, shader_file, -1, NULL, 0);
    if (wlen <= 0) {
        wlen = MultiByteToWideChar(CP_ACP, 0, shader_file, -1, NULL, 0);
    }
    wchar_t *wpath = (wchar_t*)calloc((size_t)wlen + 1, sizeof(wchar_t));
    if (!wpath) return 5;
    if (MultiByteToWideChar(CP_UTF8, 0, shader_file, -1, wpath, wlen) <= 0) {
        MultiByteToWideChar(CP_ACP, 0, shader_file, -1, wpath, wlen);
    }

    ID3D10Blob *code = NULL;
    ID3D10Blob *errs = NULL;
    HRESULT hr = fn(
        wpath,
        NULL,
        D3D_COMPILE_STANDARD_FILE_INCLUDE,
        entry,
        target,
        flags1,
        0,
        &code,
        &errs
    );
    free(wpath);

    if (FAILED(hr) || !code) {
        if (errs) {
            const char *msg = (const char*)errs->lpVtbl->GetBufferPointer(errs);
            SIZE_T len = errs->lpVtbl->GetBufferSize(errs);
            fwrite(msg, 1, len, stderr);
            errs->lpVtbl->Release(errs);
        } else {
            fprintf(stderr, "D3DCompileFromFile failed with HRESULT 0x%08lx\n", (unsigned long)hr);
        }
        if (code) code->lpVtbl->Release(code);
        return 1;
    }
    if (errs) errs->lpVtbl->Release(errs);

    const unsigned char *bytes = (const unsigned char*)code->lpVtbl->GetBufferPointer(code);
    SIZE_T size = code->lpVtbl->GetBufferSize(code);

    FILE *fp = fopen(out_header, "wb");
    if (!fp) {
        fprintf(stderr, "Failed to open output header: %s\n", out_header);
        code->lpVtbl->Release(code);
        return 6;
    }

    fprintf(fp, "const BYTE %s[] =\n{\n", var_name);
    for (SIZE_T i = 0; i < size; ++i) {
        if (i % 16 == 0) fputs("    ", fp);
        fprintf(fp, "%3u", (unsigned)bytes[i]);
        if (i + 1 < size) fputc(',', fp);
        if ((i + 1) % 16 == 0 || i + 1 == size) fputc('\n', fp);
        else fputc(' ', fp);
    }
    fprintf(fp, "};\n");
    fclose(fp);
    code->lpVtbl->Release(code);
    return 0;
}
