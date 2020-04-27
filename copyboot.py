import os

with open('boot-image.bin','rb') as in_file:
    bootdata = in_file.read(512)
print(bootdata)

with open('mantoshdd.img','r+b') as file:
    file.seek(0x0000)
    file.write(bootdata)
