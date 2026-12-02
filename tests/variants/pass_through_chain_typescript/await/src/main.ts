export async function quote(units: number): Promise<number> {
  return await route(units);
}

async function route(units: number): Promise<number> {
  return await total(units);
}

async function total(units: number): Promise<number> {
  if (units > 3) {
    return units * 4;
  }
  return units + 1;
}
