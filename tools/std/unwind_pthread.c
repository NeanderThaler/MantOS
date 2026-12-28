#include <pthread.h>

/* The cache is heap-free and its critical sections contain no calls which can
 * panic.  A test-and-set spinlock therefore keeps the unwinder thread-safe
 * without pulling POSIX threads or a syscall into the panic path. */
static void acquire(pthread_rwlock_t *lock_word) {
    while (__sync_lock_test_and_set(lock_word, 1) != 0) {
        while (*lock_word != 0) {
            __asm__ volatile("" ::: "memory");
        }
    }
}

int pthread_rwlock_rdlock(pthread_rwlock_t *lock_word) {
    acquire(lock_word);
    return 0;
}

int pthread_rwlock_wrlock(pthread_rwlock_t *lock_word) {
    acquire(lock_word);
    return 0;
}

int pthread_rwlock_unlock(pthread_rwlock_t *lock) {
    __sync_lock_release(lock);
    return 0;
}
