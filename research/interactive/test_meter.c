#include "meter.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

int main(void) {
    Frame frame;
    Meter m = {0};
    type_key(&m, '9');
    assert(m.length == 0);
    click(&m, 40, 30);
    type_key(&m, '4');
    type_key(&m, '2');
    type_key(&m, '8');
    assert(strcmp(m.digits, "42") == 0);
    type_key(&m, 127);
    type_key(&m, '3');
    click(&m, 136, 80);
    assert(strcmp(m.digits, "44") == 0 && m.focus == INCREMENT);
    paint(&m, frame);
    assert(fwrite(frame, 1, sizeof(frame), stdout) == sizeof(frame));
    for (int i=0; i<56; i++) click(&m, 136, 80);
    assert(strcmp(m.digits, "0") == 0);
    return 0;
}
