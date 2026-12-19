/* Test DLL for tests/sandbox/dll-planting.ps1 (Windows Sandbox only).
 *
 * Built once per planted name (opengl32.dll, uxtheme.dll, ...) with
 *   x86_64-w64-mingw32-gcc -shared -O2 -s -o <name>.dll marker.c
 * When any process loads it, DllMain writes
 *   C:\Users\Public\dllplant\loaded-<dll file name>-by-<exe file name>.txt
 * and nothing else: no exports, no other behaviour. The marker existing means
 * the planted copy was loaded instead of the System32 one. */
#include <windows.h>

static const wchar_t *base_name(const wchar_t *p) {
    const wchar_t *b = p;
    for (; *p; p++)
        if (*p == L'\\' || *p == L'/') b = p + 1;
    return b;
}

BOOL WINAPI DllMain(HINSTANCE self, DWORD reason, LPVOID reserved) {
    (void)reserved;
    if (reason == DLL_PROCESS_ATTACH) {
        wchar_t me[MAX_PATH], exe[MAX_PATH], path[3 * MAX_PATH];
        if (!GetModuleFileNameW(self, me, MAX_PATH)) lstrcpyW(me, L"unknown.dll");
        if (!GetModuleFileNameW(NULL, exe, MAX_PATH)) lstrcpyW(exe, L"unknown.exe");
        CreateDirectoryW(L"C:\\Users\\Public\\dllplant", NULL);
        wsprintfW(path, L"C:\\Users\\Public\\dllplant\\loaded-%s-by-%s.txt", base_name(me), base_name(exe));
        HANDLE h = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        if (h != INVALID_HANDLE_VALUE) {
            DWORD n;
            WriteFile(h, me, (DWORD)(lstrlenW(me) * sizeof(wchar_t)), &n, NULL);
            CloseHandle(h);
        }
    }
    return TRUE;
}
