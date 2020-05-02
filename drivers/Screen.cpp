#include "Screen.h"
#include "../cpu/ports.h"


Screen* Screen::instance = 0;
Screen* Screen::getInstance(){
  return Screen::instance;
}
void Screen::init(){
  Screen::instance = this;
}

void Screen::moveCursor(uint8_t x, uint8_t y){
  uint16_t pos = y * 80 + x;

  outb(0x3D4, 0x0F);
  outb(0x3D5, (uint8_t) (pos & 0xFF));
  outb(0x3D4, 0x0E);
  outb(0x3D5, (uint8_t) ((pos >> 8) & 0xFF));
}

void Screen::printLine(const char* text){
    uint8_t* cursor = &(this->buffer[0]);
    cursor+=this->linenum*80;
    uint8_t i=0;
    while(text[i]!=0){
      *cursor++ = (uint8_t)*(text+i);
      i++;
    }
    this->moveCursor(i,linenum);
    this->paint();
    this->linenum++;
}

void Screen::paint(){
  uint8_t* cursor = (uint8_t*) Screen::VIDEO_MEMORY_POINTER;
  uint16_t cur =0;
  for (int x=0;x<80;x++)
    for (int y=0;y<25;y++){
      *cursor = this->buffer[cur];
      cur++;
      *(cursor+1) = this->color_back*16+this->color_front;//(this->color_back);//<<1+this->color_front;
      cursor+=2;
    }
  }
