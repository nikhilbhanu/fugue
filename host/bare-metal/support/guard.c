/* The way out of a Rust panic, for a library built without `std`: compile this with the
 * firmware. Rust cannot return from a panic there, and to stop in an audio interrupt is a
 * sound that never ends. So whatever may panic runs inside fugue_guard, and the panic
 * handler jumps back to it.
 *
 * The frames jumped over never give back what they held: a build that ends this way loses
 * the memory it had taken so far.
 *
 * A guard may be cut into by another that ends first, as interrupts do. Threads that take
 * turns need an `innermost` each: make it _Thread_local. */
#include <setjmp.h>

static jmp_buf *volatile innermost;

/* 0 if `run` returned, 1 if it panicked. */
int fugue_guard(void (*run)(void *), void *with)
{
    jmp_buf  here;
    jmp_buf *outer = innermost;
    innermost      = &here;
    int panicked   = setjmp(here);
    if(!panicked)
        run(with);
    innermost = outer;
    return panicked;
}

void fugue_escape(void)
{
    if(innermost)
        longjmp(*innermost, 1);
}
