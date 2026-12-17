package com.example.queue;

import java.util.ArrayList;
import java.util.List;

public class Queue {
    private final List<Item> items = new ArrayList<>();
    private final int limit;

    public Queue(int limit) {
        this.limit = limit;
    }

    public boolean full() {
        return items.size() >= limit;
    }

    public List<Item> items() {
        return items;
    }
}
