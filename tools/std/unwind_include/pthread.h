#ifndef MANTOS_UNWIND_PTHREAD_H
#define MANTOS_UNWIND_PTHREAD_H

/* libunwind needs only these three RW-lock operations.  MantOS implements
 * them as short spinlocks so the unwinder does not depend on POSIX or a loader. */
typedef unsigned int pthread_rwlock_t;
#define PTHREAD_RWLOCK_INITIALIZER 0

#ifdef __cplusplus
extern "C" {
#endif

int pthread_rwlock_rdlock(pthread_rwlock_t *lock);
int pthread_rwlock_wrlock(pthread_rwlock_t *lock);
int pthread_rwlock_unlock(pthread_rwlock_t *lock);

#ifdef __cplusplus
}
#endif

#endif
