#ifndef SCREEN_H
#define SCREEN_H
#include <stdint.h>

class Screen{

  static const uint8_t COLOR_BLACK = 0x00;
  static const uint8_t COLOR_LIGHTGREEN = 0x0A;
  static const uint8_t COLOR_WHITE = 0x0F;

  static const uint32_t VIDEO_MEMORY_POINTER = 0xb8000;

  private:
    uint8_t color_back = COLOR_BLACK;
    uint8_t color_front = COLOR_LIGHTGREEN;//COLOR_WHITE;
    uint8_t linenum = 0;
    uint8_t buffer[2000];
    void moveCursor(uint8_t x, uint8_t y);
    static Screen *instance;
  public:
    static Screen* getInstance();
    void init();
    void paint();
    void printLine(const char* text);
};

#endif
