/* A heap for a library built without `std`, over two pieces of memory: a small fast one, on
 * the chip, and a large slow one. `fugue.h` says how to call heap_init and heap_large.
 *
 * The free pieces are a list in order of address, and neighbours are joined. Only the main loop
 * allocates, so there is no lock. */
#include "fugue.h"

static size_t large_from = (size_t)32 << 10;
#define UNIT 16 /* every block is a multiple of it, and starts on one */

typedef struct piece {
    size_t        bytes;
    struct piece *next;
} piece;

static struct { piece *first; uintptr_t at, end; } heaps[2];

static void put(int heap, void *block, size_t bytes)
{
    piece *new = block, *before = NULL, *after = heaps[heap].first;
    while(after && after < new)
    {
        before = after;
        after  = after->next;
    }
    new->bytes = bytes;
    new->next  = after;
    if(after && (char *)new + new->bytes == (char *)after)
    {
        new->bytes += after->bytes;
        new->next = after->next;
    }
    if(!before)
        heaps[heap].first = new;
    else if((char *)before + before->bytes == (char *)new)
    {
        before->bytes += new->bytes;
        before->next = new->next;
    }
    else
        before->next = new;
}

static void *take(int heap, size_t bytes)
{
    for(piece **link = &heaps[heap].first; *link; link = &(*link)->next)
    {
        piece *p = *link;
        if(p->bytes < bytes)
            continue;
        p->bytes -= bytes;
        if(p->bytes)
            return (char *)p + p->bytes; /* the end of it, so that the list stays as it is */
        *link = p->next;
        return p;
    }
    return NULL;
}

void heap_init(void *fast, size_t fast_bytes, void *large, size_t large_bytes)
{
    void  *memory[] = {fast, large};
    size_t bytes[]  = {fast_bytes, large_bytes};
    for(int heap = 0; heap < 2; heap++)
    {
        uintptr_t at = (uintptr_t)memory[heap], end = (at + bytes[heap]) / UNIT * UNIT;
        at                = (at + UNIT - 1) / UNIT * UNIT;
        heaps[heap].first = NULL;
        heaps[heap].at    = at;
        heaps[heap].end   = end;
        if(memory[heap] && end > at)
            put(heap, (void *)at, end - at);
    }
}

void heap_large(size_t bytes)
{
    large_from = bytes;
}

void *fugue_host_alloc(size_t bytes, size_t align)
{
    if(align > UNIT || bytes > SIZE_MAX - UNIT)
        return NULL;
    size_t whole = (bytes + UNIT - 1) / UNIT * UNIT;
    int    first = bytes >= large_from;
    void  *block = take(first, whole);
    return block ? block : take(!first, whole);
}

void fugue_host_free(void *block, size_t bytes, size_t align)
{
    uintptr_t at = (uintptr_t)block;
    (void)align;
    put(at < heaps[0].at || at >= heaps[0].end, block, (bytes + UNIT - 1) / UNIT * UNIT);
}
