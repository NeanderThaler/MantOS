#include "KernelShell.h"
#include "../drivers/Screen.h"
#include "../drivers/Keyboard.h"
#include "../libc/string.h"
#include "../drivers/Serialport.h"


void KernelShell::init(){
    this->clearBuffer();
    Screen::getInstance()->replaceCurrentLine(this->currentCommand);
}

void KernelShell::clearBuffer(){
    int i=0;
    for (;i<strlen(this->SHELLSTART);i++)
        this->currentCommand[i] = this->SHELLSTART[i];
    for (;i<strlen(this->currentCommand);i++)
        this->currentCommand[i]=0;
}

void KernelShell::executeCommand(char* cmd){
    Screen::getInstance()->printNewLine(cmd);
}

void KernelShell::handleOnKeyRelease(char chr){
    if (chr == ENTER){
        Screen::getInstance()->printNewLine(this->currentCommand);
        this->executeCommand(&(this->currentCommand[strlen(this->SHELLSTART)]) );
        this->clearBuffer();
        Screen::getInstance()->replaceCurrentLine(this->currentCommand);
    } else{
        if (chr == BACKSPACE) {
            if (strlen(this->currentCommand)>strlen(this->SHELLSTART))
                this->currentCommand[strlen(this->currentCommand)-1]=0;
        }else{
            if ( (strlen(this->currentCommand))< (sizeof this->currentCommand -2) )
                append(this->currentCommand,chr);
        }
        Screen::getInstance()->replaceCurrentLine(this->currentCommand);
    }


}
