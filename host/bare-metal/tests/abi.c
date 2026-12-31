/* The library as a C host uses it. `abi.rs` builds this and says with what.
 *
 *   play   patch want.f32 [in.f32]   the same bits as `want` (frames of two), whatever the block
 *   strike patch want.f32            the same, with key 69 pressed at the start
 *   calls  patch                     what each call takes, gives and refuses
 *   damage patch                     bytes changed or cut short: refused, or played
 *   memory patch                     every amount of memory, and a heap that fails later
 *   pieces room echo                 memory in two pieces, neither of which holds the patch
 */
#include "fugue.h"

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(ok, ...) do { if(!(ok)) { printf("FAILED, line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); exit(1); } } while(0)

static char why[160];

#ifdef BARE
/* The `core` that comes with Rust for a desktop names this, for unwinding, which is not there. */
void rust_eh_personality(void) {}

static _Alignas(16) unsigned char fast[512 << 10], large[32 << 20];
static void memory(size_t fast_bytes, size_t large_bytes)
{
    /* What was there before is there still, so a block that is read before it is written shows. */
    memset(fast, 0xa5, fast_bytes);
    memset(large, 0xa5, large_bytes);
    heap_init(fast, fast_bytes, large, large_bytes);
}
#else
static void memory(size_t fast_bytes, size_t large_bytes) { (void)fast_bytes, (void)large_bytes; }
#endif
static void all_memory(void) { memory(256 << 10, 32 << 20); }

static void *read_file(const char *path, size_t *bytes)
{
    FILE *f = fopen(path, "rb");
    CHECK(f, "cannot open %s", path);
    fseek(f, 0, SEEK_END);
    *bytes = (size_t)ftell(f);
    rewind(f);
    void *data = malloc(*bytes);
    CHECK(fread(data, 1, *bytes, f) == *bytes, "cannot read %s", path);
    fclose(f);
    return data;
}

static fugue_engine *with_patch(const void *patch, size_t bytes)
{
    fugue_engine *e;
    all_memory();
    CHECK(fugue_new(FUGUE_SAMPLE_RATE, 48, &e) == FUGUE_OK, "no engine");
    CHECK(fugue_load(e, patch, bytes, why, sizeof why) == FUGUE_OK && !*why, "%s", why);
    return e;
}

static void play(const void *patch, size_t bytes, const float *want, size_t frames, const float *in, int strike)
{
    static float left[512], right[512];
    const size_t blocks[] = {48, 1, 17, 128, 500};
    fugue_engine *e       = with_patch(patch, bytes);
    for(size_t b = 0; b < sizeof blocks / sizeof *blocks; b++)
    {
        /* The same engine each time, played on from where it was: a load is a reset. */
        CHECK(fugue_load(e, patch, bytes, why, sizeof why) == FUGUE_OK, "%s", why);
        if(strike)
            CHECK(fugue_note_on(e, 69) == FUGUE_OK, "no keys");
        size_t wrong = 0;
        float  peak  = 0;
        for(size_t at = 0, n; at < frames; at += n)
        {
            n = frames - at < blocks[b] ? frames - at : blocks[b];
            /* In place, as a callback may be. */
            if(in)
                memcpy(left, in + at, n * sizeof *in);
            CHECK(fugue_process(e, in ? left : NULL, left, right, n) == FUGUE_OK, "a block failed");
            for(size_t i = 0; i < n; i++)
            {
                wrong += memcmp(&left[i], &want[2 * (at + i)], 4) || memcmp(&right[i], &want[2 * (at + i) + 1], 4);
                peak = fmaxf(peak, fabsf(left[i]));
            }
        }
        CHECK(peak > 0.001f, "it is silent");
        CHECK(!wrong, "%zu of %zu frames differ, in blocks of %zu", wrong, frames, blocks[b]);
    }
    fugue_free(e);
    printf("%zu frames, bit for bit, in blocks of 48, 1, 17, 128 and 500\n", frames);
}

/* The peak of a tenth of a second. */
static float peak(fugue_engine *e)
{
    float l[48], r[48], most = 0;
    for(int b = 0; b < 100; b++)
    {
        CHECK(fugue_process(e, NULL, l, r, 48) == FUGUE_OK, "a block failed");
        for(int i = 0; i < 48; i++)
            most = fmaxf(most, fabsf(l[i]));
    }
    return most;
}

/* For the patch `CALLS` in abi.rs. */
static void calls(const void *patch, size_t bytes)
{
    fugue_engine   *e = (void *)&e;
    fugue_knob_info k;
    float           l[4] = {1, 1, 1, 1}, r[4] = {1, 1, 1, 1}, v = 0;

    all_memory();
    CHECK(fugue_new(44100, 48, &e) == FUGUE_BAD_RATE && !e, "44.1 kHz");
    CHECK(fugue_new(48000, 0, &e) == FUGUE_BAD_CALL && !e, "a block of 0");
    CHECK(fugue_new(48000, 48, NULL) == FUGUE_BAD_CALL, "nowhere to put it");

    CHECK(fugue_new(48000, 48, &e) == FUGUE_OK && e, "no engine");
    CHECK(fugue_process(e, NULL, l, r, 4) == FUGUE_NOT_LOADED && l[3] == 0 && r[3] == 0, "sound with no patch");
    CHECK(fugue_set_knob(e, 0, 1) == FUGUE_NOT_LOADED && !fugue_knob_count(e), "a knob with no patch");
    CHECK(fugue_load(e, NULL, 0, why, sizeof why) == FUGUE_BAD_CALL && *why, "no patch");
    CHECK(fugue_load(e, "hello", 5, why, sizeof why) == FUGUE_BAD_PATCH && *why, "no patch at all");
    char tiny[4] = "xxxx";
    CHECK(fugue_load(e, "hello", 5, tiny, 3) == FUGUE_BAD_PATCH && !tiny[2] && tiny[3] == 'x', "past the end of a message");
    CHECK(fugue_load(e, "hello", 5, NULL, 0) == FUGUE_BAD_PATCH, "no message wanted");

    CHECK(fugue_load(e, patch, bytes, why, sizeof why) == FUGUE_OK && !*why, "%s", why);
    CHECK(fugue_knob_count(e) == 5, "%zu knobs", fugue_knob_count(e));
    const fugue_knob_info want[] = {
        {"lead.level", "", 0, 1, 0.5f, FUGUE_LINEAR, 0},
        {"lead.cut", "Hz", 100, 10000, 1000, FUGUE_LOG, 0},
        {"lead.octave", "", 0, 4, 1, FUGUE_STEP, 0},
        {"lead.a_name_that_is_longer_than_there_is_room_f", "s", 0, 1, 0.5f, FUGUE_LINEAR, 0},
        {"beat.amount", "", 0, 1, 0.5f, FUGUE_LINEAR, 1},
    };
    for(size_t i = 0; i < 5; i++)
    {
        CHECK(fugue_knob(e, i, &k) == FUGUE_OK, "knob %zu", i);
        CHECK(!strcmp(k.name, want[i].name) && !strcmp(k.unit, want[i].unit), "%s in %s", k.name, k.unit);
        CHECK(k.lo == want[i].lo && k.hi == want[i].hi && k.start == want[i].start, "%s: %g to %g from %g", k.name, k.lo, k.hi, k.start);
        CHECK(k.curve == want[i].curve && k.driven == want[i].driven, "%s: %d %d", k.name, k.curve, k.driven);
    }
    CHECK(fugue_knob(e, 5, &k) == FUGUE_BAD_CALL && fugue_knob(e, 0, NULL) == FUGUE_BAD_CALL, "no such knob");

    CHECK(fugue_turn_knob(e, 0, 0.25f, &v) == FUGUE_OK && v == 0.25f, "%g", v);
    CHECK(fugue_turn_knob(e, 1, 0.5f, &v) == FUGUE_OK && fabsf(v - 1000) < 0.01f, "%g", v);
    CHECK(fugue_turn_knob(e, 1, 7, &v) == FUGUE_OK && v == 10000, "%g", v);
    CHECK(fugue_turn_knob(e, 1, -INFINITY, &v) == FUGUE_OK && v == 100, "%g", v);
    CHECK(fugue_turn_knob(e, 2, 0.6f, &v) == FUGUE_OK && v == 2, "%g", v);
    CHECK(fugue_turn_knob(e, 2, 0.6f, NULL) == FUGUE_OK, "the value is not wanted");
    CHECK(fugue_turn_knob(e, 0, NAN, &v) == FUGUE_BAD_CALL && v == 2, "not a number");
    CHECK(fugue_set_knob(e, 0, NAN) == FUGUE_BAD_CALL && fugue_set_knob(e, 5, 0) == FUGUE_BAD_CALL, "taken");
    CHECK(fugue_set_knob(e, 4, 1) == FUGUE_DRIVEN && fugue_turn_knob(e, 4, 1, &v) == FUGUE_DRIVEN, "the score's");

    /* `beat` is silent, so what is heard is `lead`, which has the keys. */
    CHECK(fugue_load(e, patch, bytes, NULL, 0) == FUGUE_OK && peak(e) == 0, "a key was down");
    CHECK(fugue_note_on(e, 128) == FUGUE_BAD_CALL && fugue_note_off(e, 200) == FUGUE_BAD_CALL, "key 128");
    CHECK(fugue_note_on(e, 69) == FUGUE_OK && peak(e) > 0.4f, "a key");
    CHECK(fugue_set_knob(e, 0, 9) == FUGUE_OK && peak(e) > 0.9f, "a knob past its end");
    CHECK(fugue_note_off(e, 69) == FUGUE_OK && (peak(e), peak(e) < 1e-3f), "let go");
    CHECK(fugue_gate(e, 1) == FUGUE_OK && fugue_gate(e, 1) == FUGUE_OK && peak(e) > 0.4f, "a gate");
    CHECK(fugue_gate(e, 0) == FUGUE_OK && (peak(e), peak(e) < 1e-3f), "a gate that falls");
    CHECK(fugue_note_on(e, 69) == FUGUE_OK && fugue_note_off(e, 69) == FUGUE_OK && peak(e) > 0.4f, "a key shorter than a block");
    CHECK(fugue_note_on(e, 60) == FUGUE_OK && fugue_note_on(e, 64) == FUGUE_OK && peak(e) > 0.4f, "two keys");
    CHECK(fugue_all_notes_off(e) == FUGUE_OK && (peak(e), peak(e) < 1e-3f), "all of them");

    /* The same through MIDI: a note at its sample, in two pieces, and what its strength is. */
    float         m[48], s[48];
    const uint8_t on[] = {0x93, 69, 127}, off[] = {0x83, 69, 0}, low[] = {0xB0, 7, 0};
    CHECK(fugue_load(e, patch, bytes, NULL, 0) == FUGUE_OK, "again");
    CHECK(fugue_midi(e, 37, on, 1) == FUGUE_OK && fugue_midi(e, 37, on + 1, 2) == FUGUE_OK, "a note");
    CHECK(fugue_process(e, NULL, m, s, 48) == FUGUE_OK, "a block failed");
    for(int i = 0; i < 48; i++)
        CHECK((m[i] != 0) == (i >= 37), "%g at %d", m[i], i);
    CHECK(peak(e) > 0.4f && fugue_midi(e, 48, off, 3) == FUGUE_OK && (peak(e), peak(e) < 1e-3f), "let go");
    CHECK(fugue_midi_knob(e, 7, 0) == FUGUE_OK && fugue_midi(e, 0, low, 3) == FUGUE_OK, "a controller");
    CHECK(fugue_note_on(e, 69) == FUGUE_OK && (peak(e), peak(e) < 1e-3f), "the level is at 0");
    CHECK(fugue_midi_knob(e, 120, 0) == FUGUE_BAD_CALL && fugue_midi_knob(e, 7, 5) == FUGUE_BAD_CALL, "nothing there");
    CHECK(fugue_midi_knob(e, 7, 4) == FUGUE_DRIVEN && fugue_midi_knob(e, 7, FUGUE_NO_KNOB) == FUGUE_OK, "the score's");
    CHECK(fugue_midi(e, 0, NULL, 1) == FUGUE_BAD_CALL && fugue_midi(e, 0, NULL, 0) == FUGUE_OK, "no bytes");
    CHECK(fugue_midi(NULL, 0, on, 3) == FUGUE_BAD_CALL, "no engine");
    CHECK(fugue_failure(e, why, sizeof why) == FUGUE_OK && !*why, "it failed: %s", why);

    CHECK(fugue_process(e, NULL, NULL, r, 4) == FUGUE_BAD_CALL && fugue_process(e, NULL, l, r, 0) == FUGUE_OK, "nothing to do");
    fugue_free(e);
    fugue_free(NULL);
    CHECK(fugue_process(NULL, NULL, l, r, 4) == FUGUE_BAD_CALL && l[0] == 0, "no engine");
    CHECK(fugue_note_on(NULL, 1) == FUGUE_BAD_CALL && !fugue_knob_count(NULL) && fugue_gate(NULL, 1) == FUGUE_BAD_CALL, "no engine");
    CHECK(fugue_load(NULL, patch, bytes, why, sizeof why) == FUGUE_BAD_CALL && *why, "no engine");
    printf("every call\n");
}

static void damage(const unsigned char *patch, size_t bytes)
{
    unsigned char *bad     = malloc(bytes);
    size_t         refused = 0;
    fugue_engine  *e       = with_patch(patch, bytes);
    float          l[48], r[48];
    srand(1);
    for(int i = 0; i < 20000; i++)
    {
        memcpy(bad, patch, bytes);
        size_t cut = i % 4 ? bytes : (size_t)rand() % bytes;
        for(int n = 0; n < 1 + i % 3; n++)
            bad[(size_t)rand() % bytes] = (unsigned char)rand();
        fugue_result got = fugue_load(e, bad, cut, why, sizeof why);
        CHECK(got != FUGUE_FAILED, "it panicked: %s", why);
        CHECK((got == FUGUE_OK) == !*why, "%d: %s", got, why);
        refused += got != FUGUE_OK;
        for(int b = 0; b < 4; b++)
        {
            fugue_result block = fugue_process(e, NULL, l, r, 48);
            CHECK(block == (got == FUGUE_OK ? FUGUE_OK : FUGUE_NOT_LOADED), "%d", block);
            for(int k = 0; k < 48; k++)
                CHECK(isfinite(l[k]) && isfinite(r[k]), "not a number");
        }
    }
    CHECK(refused > 1000 && refused < 20000, "%zu", refused);
    fugue_free(e);
    printf("damaged 20000 ways: %zu refused, the rest played\n", refused);
}

#ifdef BARE
/* heap.c's fugue_host_alloc, which abi.rs gives another name, up to so many blocks. */
static size_t left_to_give = SIZE_MAX, asked;
void *heap_alloc(size_t bytes, size_t align);
void *fugue_host_alloc(size_t bytes, size_t align)
{
    return ++asked > left_to_give ? NULL : heap_alloc(bytes, align);
}

static void little_memory(const void *patch, size_t bytes)
{
    size_t        least = 0, step = 509, all = (size_t)8 << 20;
    fugue_engine *e;
    for(size_t split = 0; split < 2; split++)
    {
        size_t refused = 0;
        least          = 0;
        for(size_t n = 0; n < all && (!least || n < least + (64 << 10)); n += step)
        {
            /* All in one piece, or a part of it on the chip. */
            memory(split ? (n < 200000 ? n : 200000) / 2 : 0, split ? n - (n < 200000 ? n : 200000) / 2 : n);
            fugue_result got = fugue_new(48000, 48, &e);
            CHECK(got == (e ? FUGUE_OK : FUGUE_NO_MEMORY), "%d", got);
            if(e)
                got = fugue_load(e, patch, bytes, why, sizeof why);
            if(got != FUGUE_OK)
            {
                CHECK(got == FUGUE_NO_MEMORY && (!e || *why), "%zu bytes: %d %s", n, got, why);
                CHECK(!least || split, "%zu bytes are enough and %zu are not", least, n);
                refused++;
            }
            else
            {
                peak(e);
                least = least ? least : n;
            }
            fugue_free(e);
        }
        CHECK(refused && least, "it fits everywhere or nowhere");
        printf("%s: %zu amounts refused, %zu bytes are enough\n", split ? "in two pieces" : "in one piece", refused, least);
    }

    /* There was room when it was asked for, and then there was not. */
    all_memory();
    CHECK(fugue_new(48000, 48, &e) == FUGUE_OK, "no engine");
    asked = 0;
    CHECK(fugue_load(e, patch, bytes, why, sizeof why) == FUGUE_OK, "%s", why);
    size_t blocks = asked, caught = 0;
    for(size_t n = 0; n < blocks; n++)
    {
        all_memory();
        left_to_give = SIZE_MAX;
        CHECK(fugue_new(48000, 48, &e) == FUGUE_OK, "no engine");
        asked            = 0;
        left_to_give     = n;
        fugue_result got = fugue_load(e, patch, bytes, why, sizeof why);
        CHECK((got == FUGUE_NO_MEMORY || got == FUGUE_FAILED) && *why, "without block %zu: %d %s", n, got, why);
        caught += got == FUGUE_FAILED;
        float l[1], r[1];
        CHECK(fugue_process(e, NULL, l, r, 1) == FUGUE_NOT_LOADED, "it plays");
        left_to_give = SIZE_MAX;
        CHECK(fugue_load(e, patch, bytes, why, sizeof why) == FUGUE_OK, "and then: %s", why);
    }
    CHECK(caught, "the guard was not needed");
    printf("%zu blocks, each refused in turn, %zu of them by the guard\n", blocks, caught);
}

static fugue_result load_in(size_t fast_bytes, size_t large_bytes, const void *patch, size_t bytes)
{
    fugue_engine *e;
    memory(fast_bytes, large_bytes);
    CHECK(fugue_new(48000, 48, &e) == FUGUE_OK, "no engine");
    fugue_result got = fugue_load(e, patch, bytes, why, sizeof why);
    float        l[48], r[48];
    CHECK(fugue_process(e, NULL, l, r, 48) == (got == FUGUE_OK ? FUGUE_OK : FUGUE_NOT_LOADED), "%d", got);
    fugue_free(e);
    return got;
}

/* For the patches `ROOM`, whose reverb has eight lines of 64 KB, and `ECHO`, whose delay is one of 256 KB. */
static void two_pieces(const void *room, size_t room_bytes, const void *echo, size_t echo_bytes)
{
    const size_t six = 6 * (64 << 10), short_of_one = 240 << 10;
    CHECK(load_in(0, six, room, room_bytes) == FUGUE_NO_MEMORY, "one piece holds it");
    CHECK(strstr(why, "fdn8 in `room` (8 blocks of 65536 bytes)"), "%s", why);

    CHECK(load_in(0, 2 * short_of_one, echo, echo_bytes) == FUGUE_OK, "it does not fit in one piece: %s", why);
    CHECK(load_in(short_of_one, short_of_one, echo, echo_bytes) == FUGUE_NO_MEMORY, "a block of 256 KB in 240");
    CHECK(strstr(why, "delay in `echo` (262144 bytes)"), "%s", why);
    /* Which piece a block goes to, and where the line is moved to. */
    memory(64 << 10, 64 << 10);
    const size_t line[] = {32 << 10, 8 << 10, SIZE_MAX};
    for(size_t i = 0; i < 3; i++)
    {
        if(i)
            heap_large(line[i]);
        for(size_t n = 4 << 10; n <= 32 << 10; n *= 2)
        {
            unsigned char *block = heap_alloc(n, 16);
            CHECK(block && (block >= large && block < large + sizeof large) == (n >= line[i]), "%zu bytes, from %zu", n, line[i]);
            fugue_host_free(block, n, 16);
        }
    }
    heap_large(line[0]);
    printf("a block larger than either piece is refused, and the host says which blocks are large\n");
}
#endif

int main(int argc, char **argv)
{
    CHECK(argc > 2, "usage: see abi.c");
    size_t      bytes, frames = 0, heard = 0;
    const void *patch = read_file(argv[2], &bytes);
    if(!strcmp(argv[1], "calls"))
        calls(patch, bytes);
    else if(!strcmp(argv[1], "damage"))
        damage(patch, bytes);
#ifdef BARE
    else if(!strcmp(argv[1], "memory"))
        little_memory(patch, bytes);
    else if(!strcmp(argv[1], "pieces"))
    {
        CHECK(argc > 3, "usage: see abi.c");
        const void *echo = read_file(argv[3], &heard);
        two_pieces(patch, bytes, echo, heard);
    }
#endif
    else
    {
        CHECK(argc > 3, "usage: see abi.c");
        const float *want = read_file(argv[3], &frames);
        const float *in   = argc > 4 ? read_file(argv[4], &heard) : NULL;
        play(patch, bytes, want, frames / 8, in, !strcmp(argv[1], "strike"));
    }
    return 0;
}
