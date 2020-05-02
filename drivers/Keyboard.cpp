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
    Screen::getInstance()->printLine("key");
    Keyboard::getInstance()->callback(regs);
    UNUSED(regs);
}

void Keyboard::init(InterruptHandler* inthandler){
    inthandler->register_interrupt_handler(IRQ1, keyboard_callback);
}

void Keyboard::callback(registers_t *regs) {
    uint8_t scancode = inb(0x60);

    if (scancode>=128){
        this->key_pressed[scancode-128] = 0;
    }else
        this->key_pressed[scancode] = 1;

    if (scancode > SC_MAX) return;
    if (scancode == BACKSPACE) {
        backspace(key_buffer);
    } else if (scancode == ENTER) {
        //user_input(key_buffer);
        this->key_buffer[0] = '\0';
    } else {
        char letter = sc_asciiLower[(int)scancode];
        if (key_pressed[0x2A])
            letter = sc_asciiUpper[(int)scancode];
        /* Remember that kprint only accepts char[] */
        if (letter!='?'){
            char str[2] = {letter, '\0'};
            append(key_buffer, letter);
        }
    }
}