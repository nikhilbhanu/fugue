/* fugue's engine, for a host written in C or C++.
 *
 * The host owns the memory, the audio and the knobs. A patch is data: the bytes that
 * `fugue-play patch.fugue --compile patch.fgm` writes. Build the firmware and its patches from
 * the same fugue: a patch of another format is refused.
 *
 *     fugue_engine *engine;
 *     char why[160];
 *     fugue_new(FUGUE_SAMPLE_RATE, 48, &engine);
 *     if(fugue_load(engine, patch, sizeof patch, why, sizeof why) != FUGUE_OK) show(why);
 *     ... and in the audio callback:
 *     fugue_process(engine, in, left, right, 48);
 *
 * WHO MAY CALL WHAT
 *   - one thread that may take its time (the main loop): fugue_new, fugue_load, fugue_free
 *   - the audio callback: fugue_process, fugue_midi and fugue_midi_knob, never two at a time on
 *     one engine
 *   - anyone, at any time, from an interrupt too: all the rest
 * No call takes a lock, and fugue_process waits for nobody. fugue_load may be called while
 * the audio runs: it waits for calls under way to end, a block at most, and until it is done
 * fugue_process gives silence. So it must not be called from an interrupt, or a thread of higher
 * priority, that can cut into one of them. fugue_free waits for nobody: no other call may be under
 * way, or come after.
 *
 * MEMORY. Only the main loop's three calls allocate and free. In a build with the feature
 * `std` that is the system's heap. In a build without, the host links the functions at the
 * end of this file. A patch that does not fit is refused by fugue_load.
 *
 * STACK. A build and a block took 24 KB and 1.6 KB on a Cortex-M7, with patches of one voice.
 */
#ifndef FUGUE_H
#define FUGUE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* The one rate there is: a compiled patch has its delays and filters worked out for it. */
#define FUGUE_SAMPLE_RATE 48000

typedef struct fugue_engine fugue_engine;

/* What a call returns. */
typedef int32_t fugue_result;
enum {
    FUGUE_OK = 0,
    /* A pointer that must not be null, a block of 0, a knob, a key or a controller that is not
     * there, not a number. */
    FUGUE_BAD_CALL = 1,
    /* A sample rate that is not FUGUE_SAMPLE_RATE. */
    FUGUE_BAD_RATE = 2,
    /* The bytes are no compiled patch, are damaged, or are of another format. */
    FUGUE_BAD_PATCH = 3,
    FUGUE_NO_MEMORY = 4,
    /* No patch is loaded: none yet, the last was refused, or one is being loaded. */
    FUGUE_NOT_LOADED = 5,
    /* The knob is the score's: the patch moves it, and it cannot be set. */
    FUGUE_DRIVEN = 6,
    /* The patch has no process for keys to play. */
    FUGUE_NO_KEYS = 7,
    /* The engine failed, which is a bug in it. It is silent until the next fugue_load. In a
     * build without `std`, the memory that the failed call had taken is lost. */
    FUGUE_FAILED = 8
};

/* How a knob's travel is divided. */
enum {
    FUGUE_LINEAR = 0,
    FUGUE_LOG = 1, /* equal turns multiply: a frequency goes by octaves */
    FUGUE_STEP = 2 /* whole numbers only */
};

typedef struct {
    char    name[48]; /* "echo.time"; a longer one is cut */
    char    unit[8];  /* "Hz", "s", or "" */
    float   lo, hi;
    float   start;    /* where it stands until it is set */
    int32_t curve;    /* FUGUE_LINEAR, FUGUE_LOG or FUGUE_STEP */
    int32_t driven;   /* 1 if the patch's score moves it, and then the host cannot */
} fugue_knob_info;

/* An engine with no patch yet. `block` is the most frames it will usually be asked for at a
 * time, and its buffers are that long; more is allowed, and costs a little.
 * On anything but FUGUE_OK, *engine is NULL. */
fugue_result fugue_new(uint32_t sample_rate, size_t block, fugue_engine **engine);

/* Play this patch from its first bar, with every knob where it starts, no key down and no
 * sound left over. This is also the reset: load the same bytes again.
 * What was loaded before is freed first, so the two never need memory together; if the new
 * patch is refused the engine is silent, and can be given another. If `patch` is NULL, nothing
 * changes. `patch` is not kept.
 * `message` gets the reason for a refusal, or "": at most `message_bytes` with the 0 at the
 * end. 160 is enough for most. It may be NULL. */
fugue_result fugue_load(fugue_engine *engine, const void *patch, size_t patch_bytes,
                        char *message, size_t message_bytes);

/* NULL is allowed. */
void fugue_free(fugue_engine *engine);

/* The next `frames` samples. `in` is what the patch hears as `live`: one channel, or NULL for
 * silence. That is all of the input a patch can take. The output is always two channels: a
 * patch in mono fills both sides. `in` may be the same buffer as an output.
 * There is no limiter here, and samples may pass 1 and -1: a patch with its knobs at their ends
 * gave 2.4 times full scale. So the host must guard its converter, with a limiter or a clip of its
 * own. A sample that is not a number is given as 0.
 * Allocates nothing. On anything but FUGUE_OK the output is silence, also on FUGUE_FAILED
 * (unless an output is NULL: then nothing is written). */
fugue_result fugue_process(fugue_engine *engine, const float *in, float *left, float *right, size_t frames);

/* The patch's knobs, in the order its source declares them, process by process. A knob keeps
 * its number until the next fugue_load. 0 without a patch. */
size_t       fugue_knob_count(const fugue_engine *engine);
fugue_result fugue_knob(const fugue_engine *engine, size_t knob, fugue_knob_info *info);

/* Set a knob to `value`, in its own unit. Past an end, it stops there; a FUGUE_STEP knob goes
 * to the nearest whole number. The next fugue_process hears it, as the start of a line of 10 to
 * 20 ms to the value if the patch sounds, so a pot or a controller needs no smoothing before this. */
fugue_result fugue_set_knob(fugue_engine *engine, size_t knob, float value);

/* Set a knob to `position`, 0 to 1 of its travel, along its curve: for a pot. *value, if it
 * is not NULL, gets the value that is. */
fugue_result fugue_turn_knob(fugue_engine *engine, size_t knob, float position, float *value);

/* Press and release a key, by MIDI number (60 is middle C, 127 the last). Keys play the first
 * process that takes notes or triggers and that the patch's own score does not play. One that
 * only takes triggers is struck by any key. The next fugue_process hears it, from its first
 * sample; of keys pressed within one block, the highest counts as the last. */
fugue_result fugue_note_on(fugue_engine *engine, uint8_t key);
fugue_result fugue_note_off(fugue_engine *engine, uint8_t key);
/* Lets go of the keys of fugue_note_on and fugue_gate. A key that only fugue_midi has pressed
 * stays down until MIDI lets it go. */
fugue_result fugue_all_notes_off(fugue_engine *engine);

/* The level of a gate input, 0 or not: call it as often as it is read. Rising, it presses key
 * 60, and falling, it releases it. */
fugue_result fugue_gate(fugue_engine *engine, int32_t high);

/* What a MIDI port has received: `bytes` as they come, in pieces of any size, a message cut in two
 * also. They take effect `at` samples into the next fugue_process, on that sample, or in a later
 * one if it is shorter. So an interrupt puts each byte in a queue with the time, and the callback
 * hands them on just before fugue_process, in order. With `at` always 0 a note is up to a block
 * off, and never the same.
 *
 * Keys are those of fugue_note_on, from any channel, and are struck as hard as they are played
 * (127 is full, 64 a quarter of the amplitude: the square); a patch hears it if its process takes
 * `vel`. The pitch wheel bends the keys of its channel, 2 semitones each way or as Registered
 * Parameter 0 says, and pedal 64 holds them. Controller 120 lets go of the channel's keys at once;
 * 123 to 127 do too, but a pedal that is down still holds them. 121 lifts the pedal and centres the
 * wheel, and 122 does nothing. Other controllers do nothing until fugue_midi_knob says what they are
 * for.
 * If more than 128 events wait, the first of them plays early. None is lost. */
fugue_result fugue_midi(fugue_engine *engine, uint32_t at, const uint8_t *bytes, size_t count);

/* Have `controller`, 0 to 119 on any channel, turn `knob` from one end of its travel to the
 * other, as fugue_turn_knob does; FUGUE_NO_KNOB takes it off again. This lasts until the next
 * fugue_load.
 * A knob on 64 takes the sustain pedal away from the keys. If the pedal is down at that moment, it
 * stays down for them until controller 121 on its channel, or FUGUE_NO_KNOB for 64 and then a
 * pedal-up, or the next fugue_load. */
#define FUGUE_NO_KNOB SIZE_MAX
fugue_result fugue_midi_knob(fugue_engine *engine, uint8_t controller, size_t knob);

/* FUGUE_FAILED if fugue_process has failed since the last fugue_load, with what the engine
 * said in `message`, to be reported. */
fugue_result fugue_failure(const fugue_engine *engine, char *message, size_t message_bytes);

/* ---- Only for a library built without `std` ----
 *
 * The host defines these two. NULL is a refusal and nothing worse. `align` is a power of two,
 * 16 at most. fugue_host_free gets the numbers the block was asked for with, so a heap needs
 * no headers. Whether a block goes to memory on the chip or outside it is decided here:
 * delay lines are the large ones, and every sample touches the small ones.
 *
 * fugue_load first asks for all it will need in one block, and gives it back at once; the
 * engine is then built in many small ones, and what is freed on the way must be used again.
 * support/heap.c is such a heap, over any two pieces of memory: see heap_init below.
 *
 * The host also compiles support/guard.c, which is how a failure in the engine becomes
 * FUGUE_FAILED where Rust cannot unwind. It keeps one `innermost` for the whole program. Where
 * threads take turns calling the engine, each needs its own: make it _Thread_local.
 *
 * On ARM the library has sections named .ARM.exidx, an entry for each function, though nothing
 * in it unwinds: the compiler writes them for this kind of target whatever it is told, and no
 * flag leaves them out. If a linker script has no place for them, or the link asks for
 * __aeabi_unwind_cpp_pr0, and the firmware throws no C++ exceptions, add to its SECTIONS
 *
 *     /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) }
 */
void *fugue_host_alloc(size_t bytes, size_t align);
void  fugue_host_free(void *block, size_t bytes, size_t align);

/* Of support/heap.c, if the host uses it. Give it the memory once, before fugue_new: a small fast
 * piece, on the chip, and a large slow one. Either may be NULL and 0. */
void heap_init(void *fast, size_t fast_bytes, void *large, size_t large_bytes);

/* Blocks of `bytes` and up go to the large piece first, and shorter ones to the fast one; what one has no
 * room for goes to the other. 32 KB unless this is called, before fugue_new. A lower number keeps
 * the fast piece for the engine's nodes; a higher one puts more delay lines in it. */
void heap_large(size_t bytes);

#ifdef __cplusplus
}
#endif
#endif
