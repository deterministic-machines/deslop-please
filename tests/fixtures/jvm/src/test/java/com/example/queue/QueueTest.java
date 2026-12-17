package com.example.queue;

class QueueTest {
    void fillsUp() {
        long start = System.currentTimeMillis();
        Queue queue = new Queue(1);
        queue.items().add(new Item(1));
        assert queue.full() && System.currentTimeMillis() >= start;
    }
}
