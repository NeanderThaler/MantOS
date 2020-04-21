#include "keyboard.h"
#include "../cpu/ports.h"
#include "../cpu/isr.h"
#include "screen.h"
#include "../libc/string.h"
#include "../libc/function.h"
#include "../kernel/kernel.h"
#include <stdint.h>

#define BACKSPACE 0x0E
#define ENTER 0x1C

static char key_buffer[256];
static char key_pressed[128];

#define SC_MAX 57
const char *sc_name[] = { "ERROR", "Esc", "1", "2", "3", "4", "5", "6",
    "7", "8", "9", "0", "-", "=", "Backspace", "Tab", "Q", "W", "E",
        "R", "T", "Y", "U", "I", "O", "P", "[", "]", "Enter", "Lctrl",
        "A", "S", "D", "F", "G", "H", "J", "K", "L", ";", "'", "`",
        "LShift", "\\", "Z", "X", "C", "V", "B", "N", "M", ",", ".",
        "/", "RShift", "Keypad *", "LAlt", "Spacebar"};
const char sc_asciiUpper[] = { '?', '?', '1', '2', '3', '4', '5', '6',
    '/', '8', '9', '0', '-', '=', '?', '?', 'Q', 'W', 'E', 'R', 'T', 'Z',
        'U', 'I', 'O', 'P', 'U', '*', '?', '?', 'A', 'S', 'D', 'F', 'G',
        'H', 'J', 'K', 'L', 'O', 'A', '`', '?', '\\', 'Z', 'X', 'C', 'V',
        'B', 'N', 'M', ';', ':', '_', '?', '?', '?', ' '};
const char sc_asciiLower[] = { '?', '?', '1', '2', '3', '4', '5', '6',
    '7', '8', '9', '0', '-', '=', '?', '?', 'q', 'w', 'e', 'r', 't', 'z',
        'u', 'i', 'o', 'q', 'u', '+', '?', '?', 'a', 's', 'd', 'f', 'g',
        'h', 'j', 'k', 'l', 'o', 'a', '`', '?', '\\', 'y', 'x', 'c', 'v',
        'b', 'n', 'm', ',', '-', '/', '?', '?', '?', ' '};

static void keyboard_callback(registers_t *regs) {
    /* The PIC leaves us the scancode in port 0x60 */
    uint8_t scancode = port_byte_in(0x60);

    if (scancode>=128){
      key_pressed[scancode-128] = 0;
    }else
      key_pressed[scancode] = 1;

    if (scancode > SC_MAX) return;
    if (scancode == BACKSPACE) {
        backspace(key_buffer);
        kprint_backspace();
    } else if (scancode == ENTER) {
        kprint("\n");
        user_input(key_buffer); /* kernel-controlled function */
        key_buffer[0] = '\0';
    } else {
        char letter = sc_asciiLower[(int)scancode];
        if (key_pressed[0x2A])
          letter = sc_asciiUpper[(int)scancode];
        /* Remember that kprint only accepts char[] */
        if (letter!='?'){
          char str[2] = {letter, '\0'};
          append(key_buffer, letter);
          kprint(str);
        }
    }
    UNUSED(regs);
}

void init_keyboard() {
   register_interrupt_handler(IRQ1, keyboard_callback);
}
