#include <stddef.h>

#include "../include/mantos/module_abi.h"

#ifdef __cplusplus
#define MANTOS_STATIC_ASSERT static_assert
#else
#define MANTOS_STATIC_ASSERT _Static_assert
#endif

MANTOS_STATIC_ASSERT(sizeof(MantosModuleContext) == 24, "module context size");
MANTOS_STATIC_ASSERT(offsetof(MantosModuleContext, exports) == 8, "context exports offset");
MANTOS_STATIC_ASSERT(offsetof(MantosModuleContext, user_data) == 16, "context user data offset");

MANTOS_STATIC_ASSERT(sizeof(MantosModuleExports) == 64, "exports table size");
MANTOS_STATIC_ASSERT(offsetof(MantosModuleExports, outb) == 8, "outb offset");
MANTOS_STATIC_ASSERT(offsetof(MantosModuleExports, serial_write) == 40, "serial write offset");
MANTOS_STATIC_ASSERT(offsetof(MantosModuleExports, register_driver) == 56, "register driver offset");

MANTOS_STATIC_ASSERT(sizeof(MantosModuleInfo) == 36, "module header size");
MANTOS_STATIC_ASSERT(offsetof(MantosModuleInfo, architecture) == 8, "architecture offset");
MANTOS_STATIC_ASSERT(offsetof(MantosModuleInfo, relocation_count) == 32, "relocation count offset");

int main(void) {
    return 0;
}
