#include "../queue/queue.hpp"

int queued(const Queue& queue) { return queue.size(); }
int batched(const Batch& batch) { return batch.size(); }
