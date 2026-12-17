package com.example.engine;

import com.example.service.Application;

public class Engine {
    public static void push(Application app) {
        app.items().add("engine");
    }
}
