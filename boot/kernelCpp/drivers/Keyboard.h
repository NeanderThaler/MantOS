#ifndef KEYBOARD_H
#define KEYBOARD_H

#include <stdint.h>
#include "../cpu/InterruptHandler.h"

#define BACKSPACE 0x0E
#define ENTER 0x1C

#define SC_MAX 57

/*const char *sc_name[] = { "ERROR", "Esc", "1", "2", "3", "4", "5", "6",
                          "7", "8", "9", "0", "-", "=", "Backspace", "Tab", "Q", "W", "E",
                          "R", "T", "Y", "U", "I", "O", "P", "[", "]", "Enter", "Lctrl",
                          "A", "S", "D", "F", "G", "H", "J", "K", "L", ";", "'", "`",
                          "LShift", "\\", "Z", "X", "C", "V", "B", "N", "M", ",", ".",
                          "/", "RShift", "Keypad *", "LAlt", "Spacebar"};*/
const char sc_asciiUpper[] = { 0x00, 0x00, '!', '"', '|', '$', '%', '&',
                               '/', '(', ')', '=', '?', '=', '?', 0x00, 'Q', 'W', 'E', 'R', 'T', 'Z',
                               'U', 'I', 'O', 'P', 0x9A, '*', 0x00, 0x00, 'A', 'S', 'D', 'F', 'G',
                               'H', 'J', 'K', 'L', 0x99, 0x8E, '`', 0x00, '\\', 'Y', 'X', 'C', 'V',
                               'B', 'N', 'M', ';', ':', '_', 0x00, 0x00, 0x00, ' '};
const char sc_asciiLower[] = { 0x00, 0x00, '1', '2', '3', '4', '5', '6',
                               '7', '8', '9', '0', 0xE1, '=', 0x00, 0x00, 'q', 'w', 'e', 'r', 't', 'z',
                               'u', 'i', 'o', 'p', 0x81, '+', 0x00, 0x00, 'a', 's', 'd', 'f', 'g',
                               'h', 'j', 'k', 'l', 0x94, 0x84, '`', 0x00, '\\', 'y', 'x', 'c', 'v',
                               'b', 'n', 'm', ',', '-', '/', 0x00, 0x00, 0x00, ' '};

class IKeyHandler{
public:
    virtual void handleOnKeyRelease(char);
};

class Keyboard{
  private:
    char key_buffer[256];
    char key_pressed[128];
    static Keyboard *instance;

    IKeyHandler *keyhandler = 0;
public:
    static Keyboard* getInstance();
    void init(InterruptHandler*);
    void callback(registers_t *regs);
    void setKeyHandler(IKeyHandler*);
};

#endif
