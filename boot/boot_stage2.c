#include <stdint.h>
#include "../drivers/serialport.h"


class Screen{

  static const uint8_t COLOR_BLACK = 0x00;
  static const uint8_t COLOR_LIGHTGREEN = 0x0A;
  static const uint8_t COLOR_WHITE = 0x0F;

  private:

    uint8_t* video_memory_start = (uint8_t*) 0xb8000;
    uint8_t* cursor = (uint8_t*) 0xb8000;
    uint8_t color_back = COLOR_BLACK;
    uint8_t color_front = COLOR_LIGHTGREEN;//COLOR_WHITE;
  public:
    char buffer[2000];
    void paint();
    void printInLine(const char* text, uint8_t linenum);
};

void Screen::printInLine(const char* text, uint8_t linenum){
    char* cursor = &(this->buffer[0]);
    cursor+=linenum*80;
    int i=0;
    while(text[i]!=0){
      *cursor++ = *text++;
    }
}

void Screen::paint(){
  uint16_t cur =0;
  for (int x=0;x<80;x++)
    for (int y=0;y<25;y++){
      *this->cursor = this->buffer[cur];
      cur++;
      *(this->cursor+1) = this->color_back*16+this->color_front;//(this->color_back);//<<1+this->color_front;
      this->cursor+=2;
    }
}

void main() {
    Screen screen = Screen();
    screen.printInLine("MantOS",1);
    screen.paint();
}
