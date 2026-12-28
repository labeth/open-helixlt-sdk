/* ENGMODEL-OWNER-UNIT: FU-SDK-TEMPLATES */
#ifndef AUDIO_H
#define AUDIO_H
#include <stdint.h>
void audio_start(void);
/* Move every received sample to the transmitter; returns the number moved. */
uint32_t audio_poll(void);
#endif
