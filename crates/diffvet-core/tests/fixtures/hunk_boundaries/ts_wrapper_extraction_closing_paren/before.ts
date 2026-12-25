export async function loadUser(
  baseUrl: string,
  userId: string,
  includeRoles: boolean,
): Promise<User> {
  const url = `${baseUrl}/users/${userId}`;
  const res = await fetch(url);
  return res.json();
}
