package com.example.service;

import java.util.ArrayList;
import java.util.List;

public class Application {
    private final List<String> items = new ArrayList<>();
    private final int limit;

    public Application(int limit) {
        this.limit = limit;
    }

    public boolean full() {
        return items.size() >= limit;
    }

    public List<String> items() {
        return items;
    }
}
