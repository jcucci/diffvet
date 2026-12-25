export async function loadUser(
  baseUrl: string,
  userId: string,
  includeRoles: boolean,
): Promise<User> {
  return loadUserWithOptions(baseUrl, userId, includeRoles, 5000);
}

export async function loadUserWithOptions(
  baseUrl: string,
  userId: string,
  includeRoles: boolean,
  timeoutMs: number,
): Promise<User> {
  const url = `${baseUrl}/users/${userId}`;
  const res = await fetch(url);
  return res.json();
}
