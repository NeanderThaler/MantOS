#ifndef MANTOS_KERNELSHELL_H
#define MANTOS_KERNELSHELL_H

#include "../drivers/Keyboard.h"

class KernelShell: public IKeyHandler {

    private:
        char currentCommand[65];
        char* SHELLSTART = "K>";
        void clearBuffer();
    public:
    void init();
    void handleOnKeyRelease(char);
    void executeCommand(char*);

};


#endif //MANTOS_KERNELSHELL_H
