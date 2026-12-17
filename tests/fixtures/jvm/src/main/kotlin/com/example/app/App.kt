package com.example.app

import com.example.queue.Item
import com.example.queue.Queue

fun push(queue: Queue, item: Item) {
    queue.items().add(item)
}
