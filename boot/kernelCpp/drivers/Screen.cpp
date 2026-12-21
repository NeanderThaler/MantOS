#include "Screen.h"
#include "../cpu/ports.h"
#include "../libc/mini_printf.h"
#include "../drivers/Serialport.h"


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

    this->cursor_lastx = x;
    this->cursor_lasty = y;

}

void Screen::replaceCurrentLine(const char* text){
    uint8_t* cursor = &(this->buffer[0]);
    cursor+=this->linenum*NUM_CHARS;
    uint8_t i=0;
    while(text[i]!=0){
        *cursor++ = (uint8_t)*(text+i);
        i++;
    }
    this->moveCursor(i,linenum);
    for (;i<NUM_CHARS;i++)
        *cursor++ =' ';
    this->paint();
}

void Screen::printNewLine(const char* text){

    uint8_t* cursor = &(this->buffer[0]);
    cursor+=this->linenum*NUM_CHARS;
    uint8_t i=0;
    while(text[i]!=0){
      *cursor++ = (uint8_t)*(text+i);
      i++;
    }
    this->moveCursor(i,linenum);
    this->paint();

    if (this->linenum>=NUM_LINES-1)
        this->ShiftLinesUp();

    this->linenum++;
}

void Screen::ShiftLinesUp() {
    int i=0;
    for (;i<sizeof this->buffer-NUM_CHARS;i++)
        this->buffer[i]=this->buffer[i+NUM_CHARS];
    for (;i<sizeof this->buffer;i++)
        this->buffer[i] = ' ';
    this->paint();
    this->cursor_lasty--;
    this->moveCursor(this->cursor_lastx,this->cursor_lasty);
    this->linenum--;
}


void Screen::paint(){
  uint8_t* cursor = (uint8_t*) Screen::VIDEO_MEMORY_POINTER;
  uint16_t cur =0;
  for (int x=0;x<NUM_CHARS;x++)
      for (int y=0;y<NUM_LINES;y++){
      *cursor = this->buffer[cur];
      cur++;
      *(cursor+1) = this->color_back*16+this->color_front;//(this->color_back);//<<1+this->color_front;
      cursor+=2;
    }
  }

void Screen::clear(){
    uint16_t cur = 0;
    for (int x=0;x<NUM_CHARS;x++)
        for (int y=0;y<NUM_LINES;y++) {
            this->buffer[cur] = ' ';
            cur++;
        }
    this->moveCursor(0,0);
    this->linenum=0;
    this->paint();

}
