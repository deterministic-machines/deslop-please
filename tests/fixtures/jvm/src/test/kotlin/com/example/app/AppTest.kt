package com.example.app

import com.example.queue.Queue

class AppTest {
    fun clearsTheQueue() {
        val queue = Queue(1)
        queue.items().clear()
        Thread.sleep(10)
    }
}
