#include "Keyboard.h"
#include "../cpu/InterruptHandler.h"
#include "../libc/string.h"
#include "../cpu/ports.h"
#include "../libc/function.h"
#include "../drivers/Screen.h"

Keyboard* Keyboard::instance = 0;
Keyboard* Keyboard::getInstance(){
    return Keyboard::instance;
}

static void keyboard_callback(registers_t *regs) {
    Keyboard::getInstance()->callback(regs);
    UNUSED(regs);
}

void Keyboard::init(InterruptHandler* inthandler){
    Keyboard::instance = this;
    inthandler->register_interrupt_handler(IRQ1, keyboard_callback);
}

void Keyboard::callback(registers_t *regs) {
    uint8_t scancode = inb(0x60);


    if (scancode>=128){
        this->key_pressed[scancode-128] = 0;
    }else
        this->key_pressed[scancode] = 1;

    char result = 0;
    if (scancode > SC_MAX) return;
    if (scancode == BACKSPACE) {
        result = scancode;
    } else if (scancode == ENTER) {
        result = scancode;
        //this->key_buffer[0] = '\0';
    } else {
        char letter = sc_asciiLower[(int)scancode];
        if (key_pressed[0x2A])
            letter = sc_asciiUpper[(int)scancode];
        if (letter!=0x00){
            result = letter;
        }
    }
    if (result!=0 && this->keyhandler!=0) {
        this->keyhandler->handleOnKeyRelease(result);
    }
}

void Keyboard::setKeyHandler(IKeyHandler* kh){
    this->keyhandler = kh;
}


void IKeyHandler::handleOnKeyRelease(char chr){
    Screen::getInstance()->printNewLine("IKeyHandler: this shouldnt appear");
}